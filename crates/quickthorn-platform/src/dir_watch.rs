//! Native Windows non-recursive directory watcher built directly on
//! `ReadDirectoryChangesW`.
//!
//! Why not `notify::ReadDirectoryChangesWatcher` on Windows?
//! - `notify` 8.2 uses a 16 KiB buffer and asks for security/creation/access
//!   changes, which overflows within dozens of files during a bulk copy/delete.
//! - Its completion callback ignores `bytes_written == 0` (the Win32 overflow
//!   signal), silently dropping events instead of emitting a rescan.
//!
//! This wrapper uses a 64 KiB buffer (the maximum SMB-safe size), listens only
//! for name/attribute/size/write changes, treats both `ERROR_NOTIFY_ENUM_DIR`
//! and `bytes_transferred == 0` as [`DirWatchEvent::Rescan`], arms the first
//! `ReadDirectoryChangesW` before returning from [`WindowsDirWatcher::start`],
//! and cancels overlapped I/O cleanly before freeing its buffer on drop.

use std::ffi::{c_void, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, ERROR_OPERATION_ABORTED,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED,
    FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// 64 KiB — largest buffer size accepted by both local NTFS/ReFS and SMB shares
/// for `ReadDirectoryChangesW` (4x `notify`'s 16 KiB buffer).
const WATCH_BUFFER_BYTES: usize = 64 * 1024;

/// The least time between two reads of the change buffer. The first change is
/// reported at once; those that follow collect in the kernel. Reading them as
/// they come wakes this thread for every file, and the folder is locked each
/// time: moving or copying 2,000 files took a quarter to nearly half longer.
const READ_INTERVAL_MS: u32 = 50;

/// Changes that affect a directory listing. Deliberately omits security,
/// creation-time, and last-access notifications that amplify churn during bulk
/// file operations without changing displayed rows.
const WATCH_NOTIFY_FILTER: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
    | FILE_NOTIFY_CHANGE_DIR_NAME
    | FILE_NOTIFY_CHANGE_ATTRIBUTES
    | FILE_NOTIFY_CHANGE_SIZE
    | FILE_NOTIFY_CHANGE_LAST_WRITE;

/// One change reported for the directly watched directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirWatchEvent {
    Created(OsString),
    Deleted(OsString),
    Modified(OsString),
    /// Buffer overflow, backend error, or unmappable record — caller must rescan.
    Rescan,
}

/// Wrapper making a Win32 `HANDLE` explicitly `Send` between threads.
struct SendHandle(HANDLE);

// SAFETY: Win32 directory and event handles are process-global kernel object
// references and safe to move across threads when ownership/lifetime is
// synchronized by `WindowsDirWatcher`.
unsafe impl Send for SendHandle {}

/// Active non-recursive Windows directory watcher. Dropping stops and joins
/// the background watcher thread without hanging.
pub struct WindowsDirWatcher {
    stop_event: SendHandle,
    thread: Option<JoinHandle<()>>,
}

impl WindowsDirWatcher {
    /// Start watching `dir` non-recursively. Returns only after the directory
    /// handle is open and the first `ReadDirectoryChangesW` call is armed in
    /// the kernel so immediately subsequent mutations are observed.
    pub fn start<F>(dir: &Path, on_event: F) -> io::Result<Self>
    where
        F: Fn(DirWatchEvent) + Send + 'static,
    {
        let meta = std::fs::metadata(dir)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not a directory: {}", dir.display()),
            ));
        }

        let wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `wide` is NUL-terminated UTF-16 valid for the duration of the call.
        let dir_handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if dir_handle == INVALID_HANDLE_VALUE || dir_handle.is_null() {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: creating anonymous manual-reset Win32 events.
        let stop_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if stop_event.is_null() {
            let err = io::Error::last_os_error();
            // SAFETY: `dir_handle` is valid and owned here.
            unsafe { CloseHandle(dir_handle) };
            return Err(err);
        }
        let io_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if io_event.is_null() {
            let err = io::Error::last_os_error();
            // SAFETY: both handles are valid and owned here.
            unsafe {
                CloseHandle(stop_event);
                CloseHandle(dir_handle);
            }
            return Err(err);
        }

        let (ready_tx, ready_rx) = mpsc::sync_channel::<io::Result<()>>(1);
        let worker_dir = SendHandle(dir_handle);
        let worker_io = SendHandle(io_event);
        let worker_stop = SendHandle(stop_event);

        let spawned = thread::Builder::new()
            .name("quickthorn-win-watch".to_owned())
            .spawn(move || {
                watch_thread(worker_dir, worker_io, worker_stop, ready_tx, on_event);
            });

        let thread = match spawned {
            Ok(handle) => handle,
            Err(err) => {
                // SAFETY: thread failed to spawn so no one else holds these handles.
                unsafe {
                    CloseHandle(io_event);
                    CloseHandle(stop_event);
                    CloseHandle(dir_handle);
                }
                return Err(err);
            }
        };

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop_event: SendHandle(stop_event),
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                // SAFETY: worker thread has exited and closed `dir_handle` and `io_event`.
                unsafe { CloseHandle(stop_event) };
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                // SAFETY: worker thread has exited.
                unsafe { CloseHandle(stop_event) };
                Err(io::Error::other(
                    "windows watcher thread exited before arming",
                ))
            }
        }
    }
}

impl Drop for WindowsDirWatcher {
    fn drop(&mut self) {
        // SAFETY: `stop_event` stays valid until after `thread.join()` completes.
        unsafe {
            SetEvent(self.stop_event.0);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // SAFETY: worker thread has exited so `stop_event` has no remaining readers.
        unsafe {
            CloseHandle(self.stop_event.0);
        }
    }
}

fn watch_thread<F>(
    dir_handle: SendHandle,
    io_event: SendHandle,
    stop_event: SendHandle,
    ready_tx: mpsc::SyncSender<io::Result<()>>,
    on_event: F,
) where
    F: Fn(DirWatchEvent) + Send + 'static,
{
    // 4-byte aligned buffer required by `FILE_NOTIFY_INFORMATION`.
    let mut aligned_buf = vec![0u32; WATCH_BUFFER_BYTES / std::mem::size_of::<u32>()];
    let mut ready_tx = Some(ready_tx);

    loop {
        // SAFETY: manual-reset `io_event` is valid and owned by this thread.
        unsafe {
            ResetEvent(io_event.0);
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = io_event.0;

        // SAFETY: `aligned_buf` is 4-byte aligned and stays pinned in place
        // until overlapped completion or `CancelIoEx` + `GetOverlappedResult`.
        let issued = unsafe {
            ReadDirectoryChangesW(
                dir_handle.0,
                aligned_buf.as_mut_ptr().cast::<c_void>(),
                WATCH_BUFFER_BYTES as u32,
                0, // non-recursive
                WATCH_NOTIFY_FILTER,
                std::ptr::null_mut(),
                &mut overlapped,
                None,
            )
        };

        if issued == 0 {
            let err = io::Error::last_os_error();
            let raw = err.raw_os_error().map(|c| c as u32);
            if raw != Some(ERROR_IO_PENDING) {
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(Err(err));
                    break;
                }
                if raw == Some(ERROR_NOTIFY_ENUM_DIR) {
                    on_event(DirWatchEvent::Rescan);
                    continue;
                }
                on_event(DirWatchEvent::Rescan);
                break;
            }
        }

        // First `ReadDirectoryChangesW` is now armed in the kernel.
        if let Some(tx) = ready_tx.take() {
            let _ = tx.send(Ok(()));
        }

        let wait_handles = [stop_event.0, io_event.0];
        // SAFETY: both handles remain valid for the duration of the wait.
        let waited = unsafe { WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, INFINITE) };
        if waited == WAIT_OBJECT_0 {
            // Stop requested: cancel the in-flight overlapped I/O and wait for
            // the kernel to finish touching `aligned_buf` before freeing it.
            // SAFETY: `dir_handle` and `overlapped` are valid.
            unsafe {
                CancelIoEx(dir_handle.0, &overlapped);
                let mut ignored = 0u32;
                let _ = GetOverlappedResult(dir_handle.0, &overlapped, &mut ignored, 1);
            }
            break;
        }
        if waited != WAIT_OBJECT_0 + 1 {
            // Unexpected wait failure: cancel overlapped I/O safely before exit.
            unsafe {
                CancelIoEx(dir_handle.0, &overlapped);
                let mut ignored = 0u32;
                let _ = GetOverlappedResult(dir_handle.0, &overlapped, &mut ignored, 1);
            }
            on_event(DirWatchEvent::Rescan);
            break;
        }

        let mut bytes_transferred = 0u32;
        // SAFETY: `io_event` is signaled so overlapped completion is ready.
        let ok =
            unsafe { GetOverlappedResult(dir_handle.0, &overlapped, &mut bytes_transferred, 0) };
        if ok == 0 {
            // SAFETY: retrieving last error after failed Win32 call.
            let code = unsafe { GetLastError() };
            if code == ERROR_NOTIFY_ENUM_DIR {
                on_event(DirWatchEvent::Rescan);
                continue;
            }
            if code == ERROR_OPERATION_ABORTED {
                break;
            }
            on_event(DirWatchEvent::Rescan);
            break;
        }

        if bytes_transferred == 0 {
            // Win32 reports zero bytes transferred when the notification buffer
            // overflowed. Surface as an explicit Rescan rather than dropping it.
            on_event(DirWatchEvent::Rescan);
            continue;
        }

        let len = (bytes_transferred as usize).min(WATCH_BUFFER_BYTES);
        // SAFETY: `aligned_buf` is initialized for `WATCH_BUFFER_BYTES` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(aligned_buf.as_ptr().cast::<u8>(), len) };
        parse_notify_buffer(bytes, &on_event);

        // SAFETY: `stop_event` stays valid until this thread has ended.
        if unsafe { WaitForSingleObject(stop_event.0, READ_INTERVAL_MS) } == WAIT_OBJECT_0 {
            break;
        }
    }

    // SAFETY: worker owns `io_event` and `dir_handle` exclusively; `stop_event`
    // is closed by `WindowsDirWatcher::drop` after joining this thread.
    unsafe {
        CloseHandle(io_event.0);
        CloseHandle(dir_handle.0);
    }
}

/// Parse one raw `FILE_NOTIFY_INFORMATION` buffer into [`DirWatchEvent`]s.
///
/// Any malformed record or unknown action emits [`DirWatchEvent::Rescan`]
/// rather than guessing or panicking.
fn parse_notify_buffer(bytes: &[u8], emit: &impl Fn(DirWatchEvent)) {
    if bytes.is_empty() {
        emit(DirWatchEvent::Rescan);
        return;
    }

    let mut offset = 0usize;
    loop {
        if offset.saturating_add(12) > bytes.len() {
            emit(DirWatchEvent::Rescan);
            return;
        }
        let next_entry_offset = u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let action = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]);
        let name_byte_len = u32::from_le_bytes([
            bytes[offset + 8],
            bytes[offset + 9],
            bytes[offset + 10],
            bytes[offset + 11],
        ]) as usize;

        let name_start = offset + 12;
        let Some(name_end) = name_start.checked_add(name_byte_len) else {
            emit(DirWatchEvent::Rescan);
            return;
        };
        if name_byte_len == 0 || !name_byte_len.is_multiple_of(2) || name_end > bytes.len() {
            emit(DirWatchEvent::Rescan);
            return;
        }

        let name_slice = &bytes[name_start..name_end];
        let mut units = Vec::with_capacity(name_byte_len / 2);
        for chunk in name_slice.as_chunks::<2>().0 {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        // Non-recursive watch entries must be direct child filenames.
        if units
            .iter()
            .any(|&u| u == 0 || u == b'\\' as u16 || u == b'/' as u16)
        {
            emit(DirWatchEvent::Rescan);
        } else {
            let name = OsString::from_wide(&units);
            match action {
                FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME => {
                    emit(DirWatchEvent::Created(name));
                }
                FILE_ACTION_REMOVED | FILE_ACTION_RENAMED_OLD_NAME => {
                    emit(DirWatchEvent::Deleted(name));
                }
                FILE_ACTION_MODIFIED => {
                    emit(DirWatchEvent::Modified(name));
                }
                _ => emit(DirWatchEvent::Rescan),
            }
        }

        if next_entry_offset == 0 {
            break;
        }
        let Some(next) = offset.checked_add(next_entry_offset) else {
            emit(DirWatchEvent::Rescan);
            return;
        };
        if next <= offset || next >= bytes.len() {
            emit(DirWatchEvent::Rescan);
            return;
        }
        offset = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_record(next_offset: u32, action: u32, name: &str) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let name_bytes = (units.len() * 2) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(&next_offset.to_le_bytes());
        out.extend_from_slice(&action.to_le_bytes());
        out.extend_from_slice(&name_bytes.to_le_bytes());
        for u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        out
    }

    #[test]
    fn empty_buffer_emits_rescan() {
        let events = std::cell::RefCell::new(Vec::new());
        parse_notify_buffer(&[], &|ev| events.borrow_mut().push(ev));
        assert_eq!(*events.borrow(), vec![DirWatchEvent::Rescan]);
    }

    #[test]
    fn parses_chained_create_modify_rename_delete_records() {
        let mut r1 = encode_record(0, FILE_ACTION_ADDED, "a.txt");
        let r1_len = r1.len() as u32;
        r1[0..4].copy_from_slice(&r1_len.to_le_bytes());

        let mut r2 = encode_record(0, FILE_ACTION_RENAMED_OLD_NAME, "a.txt");
        let r2_len = r2.len() as u32;
        r2[0..4].copy_from_slice(&r2_len.to_le_bytes());

        let mut r3 = encode_record(0, FILE_ACTION_RENAMED_NEW_NAME, "b.txt");
        let r3_len = r3.len() as u32;
        r3[0..4].copy_from_slice(&r3_len.to_le_bytes());

        let r4 = encode_record(0, FILE_ACTION_REMOVED, "b.txt");

        let mut buf = Vec::new();
        buf.extend_from_slice(&r1);
        buf.extend_from_slice(&r2);
        buf.extend_from_slice(&r3);
        buf.extend_from_slice(&r4);

        let events = std::cell::RefCell::new(Vec::new());
        parse_notify_buffer(&buf, &|ev| events.borrow_mut().push(ev));
        assert_eq!(
            *events.borrow(),
            vec![
                DirWatchEvent::Created(OsString::from("a.txt")),
                DirWatchEvent::Deleted(OsString::from("a.txt")),
                DirWatchEvent::Created(OsString::from("b.txt")),
                DirWatchEvent::Deleted(OsString::from("b.txt")),
            ]
        );
    }

    #[test]
    fn unknown_action_emits_rescan() {
        let buf = encode_record(0, 99, "weird.txt");
        let events = std::cell::RefCell::new(Vec::new());
        parse_notify_buffer(&buf, &|ev| events.borrow_mut().push(ev));
        assert_eq!(*events.borrow(), vec![DirWatchEvent::Rescan]);
    }

    #[test]
    fn start_and_drop_watcher_delivers_events_without_hanging() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (tx, rx) = mpsc::channel();
        let watcher = WindowsDirWatcher::start(dir.path(), move |ev| {
            let _ = tx.send(ev);
        })
        .expect("start watcher");

        let file = dir.path().join("hello.txt");
        std::fs::write(&file, b"hello").expect("write");

        let mut saw_create = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if let Ok(ev) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                if ev == DirWatchEvent::Created(OsString::from("hello.txt")) {
                    saw_create = true;
                    break;
                }
            }
        }
        drop(watcher);
        assert!(saw_create, "expected Created event for hello.txt");
    }

    /// Changes made while the watcher waits before its next read are kept.
    #[test]
    fn a_burst_of_changes_is_reported_in_full() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (tx, rx) = mpsc::channel();
        let _watcher = WindowsDirWatcher::start(dir.path(), move |ev| {
            let _ = tx.send(ev);
        })
        .expect("start watcher");
        for n in 0..300 {
            std::fs::write(dir.path().join(n.to_string()), b"x").expect("write");
        }
        let mut created = std::collections::BTreeSet::new();
        while created.len() < 300 {
            match rx.recv_timeout(std::time::Duration::from_secs(5)) {
                Ok(DirWatchEvent::Created(name)) => drop(created.insert(name)),
                Ok(DirWatchEvent::Rescan) => return,
                Ok(_) => {}
                Err(_) => panic!("only {} of 300 new files were reported", created.len()),
            }
        }
    }
}
