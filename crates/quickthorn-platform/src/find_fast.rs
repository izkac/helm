//! Portable local-filesystem read-only fast paths for recursive find.
//!
//! On Windows, uses native `ntdll` directory/file opens relative to the parent
//! directory handle (`NtOpenFile` with `OBJECT_ATTRIBUTES.RootDirectory`) and
//! `NtQueryDirectoryFile(FileFullDirectoryInformation)` with a thread-local
//! recycled 64 KiB buffer. That skips full path parsing, avoids `PathBuf` and
//! `Arc<OsStr>` heap allocations for non-matching entries, and lets callers
//! stream discovered subdirectories onto their work queue after every kernel
//! batch before the parent directory finishes listing.
//!
//! On other platforms, every entry point returns a fallback signal so
//! `quickthorn-core` stays free of `#[cfg(target_os)]` branching.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Outcome of attempting a native direct-local directory visit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisitOutcome {
    /// Directory was read to completion (or stopped early on `cancel`).
    Done,
    /// Caller should fall back to `VfsProvider::list` (non-Windows or
    /// unsupported filesystem on the very first directory query).
    Fallback,
}

/// Borrowed view of one native directory record during [`visit_local_dir_handle`].
#[derive(Debug, Clone, Copy)]
pub struct LocalDirRecord<'a> {
    pub name_wide: &'a [u16],
    pub size: u64,
    pub mtime: Option<i64>,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub is_readonly: bool,
    pub is_system: bool,
    pub is_reparse_surrogate: bool,
    /// Reading it would first download it ([`crate::online_only`]).
    pub is_online_only: bool,
}

impl LocalDirRecord<'_> {
    /// Materialize the UTF-16 filename into a shared `Arc<OsStr>` (only called
    /// for entries that are descended or match filters).
    #[inline]
    pub fn to_arc_os_str(&self) -> Arc<OsStr> {
        wide_to_arc_os_str(self.name_wide)
    }
}

/// Convert a UTF-16 Windows filename slice into a shared `Arc<OsStr>`.
#[inline]
pub fn wide_to_arc_os_str(wide: &[u16]) -> Arc<OsStr> {
    #[cfg(windows)]
    {
        crate::dir_enum::RawRecordView {
            name_wide: wide,
            attributes: 0,
            reparse_tag: 0,
            size: 0,
            last_write: 0,
        }
        .to_raw_entry()
        .name
    }
    #[cfg(not(windows))]
    {
        let _ = wide;
        Arc::from(OsStr::new(""))
    }
}

/// Open local directory handle suitable for relative child opens and streaming
/// `NtQueryDirectoryFile` enumeration.
#[derive(Clone)]
pub struct LocalDirHandle {
    #[cfg(windows)]
    inner: Arc<win_nt::OwnedDirHandle>,
}

impl LocalDirHandle {
    /// Open a local directory by path. Returns `Ok(None)` on non-Windows.
    pub fn open(path: &Path, known_dir: bool) -> io::Result<Option<Self>> {
        #[cfg(windows)]
        {
            win_nt::open_dir_path(path, known_dir).map(|h| Some(Self { inner: Arc::new(h) }))
        }
        #[cfg(not(windows))]
        {
            let _ = (path, known_dir);
            Ok(None)
        }
    }

    /// Open a direct child subdirectory relative to this open parent directory
    /// handle via `NtOpenFile` (`RootDirectory = self`), skipping full path
    /// parsing and kernel parent traversal.
    pub fn open_subdir(&self, name_wide: &[u16]) -> io::Result<Self> {
        #[cfg(windows)]
        {
            win_nt::open_dir_relative(self.inner.raw(), name_wide)
                .map(|h| Self { inner: Arc::new(h) })
        }
        #[cfg(not(windows))]
        {
            let _ = name_wide;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "relative native opens are Windows-only",
            ))
        }
    }

    /// Open a direct child regular disk file relative to this open parent
    /// directory handle for sequential reading (`FILE_SEQUENTIAL_ONLY`),
    /// verifying `FILE_TYPE_DISK`.
    pub fn open_sequential_disk_file(&self, name_wide: &[u16]) -> Option<io::Result<File>> {
        #[cfg(windows)]
        {
            Some(win_nt::open_file_relative(self.inner.raw(), name_wide))
        }
        #[cfg(not(windows))]
        {
            let _ = name_wide;
            None
        }
    }
}

/// Event emitted during [`visit_local_dir_handle`].
#[derive(Debug, Clone, Copy)]
pub enum DirVisitEvent<'a> {
    /// One borrowed directory record (`. ` and `..` already filtered).
    Record(LocalDirRecord<'a>),
    /// One kernel directory query buffer just finished; callers may stream
    /// accumulated subdirectories to worker threads before the next query.
    BatchEnd,
}

/// Visit every entry in an already-open [`LocalDirHandle`] with zero filename
/// heap allocations for skipped records, emitting [`DirVisitEvent::BatchEnd`]
/// after each kernel directory buffer so callers can stream subdirectories to
/// worker threads before the parent directory finishes listing.
///
/// [`VisitOutcome::Fallback`] is only ever returned before any record has been
/// passed to `on_event` (unsupported filesystem on the first query).
#[cfg(windows)]
pub fn visit_local_dir_handle(
    handle: &LocalDirHandle,
    cancel: &AtomicBool,
    on_event: impl FnMut(DirVisitEvent<'_>),
) -> io::Result<VisitOutcome> {
    win_nt::visit_dir_handle(handle.inner.raw(), cancel, on_event)
}

#[cfg(not(windows))]
pub fn visit_local_dir_handle(
    _handle: &LocalDirHandle,
    _cancel: &AtomicBool,
    _on_event: impl FnMut(DirVisitEvent<'_>),
) -> io::Result<VisitOutcome> {
    Ok(VisitOutcome::Fallback)
}

/// Open a local disk file by path for sequential read-only content scanning.
/// Returns `None` on platforms that do not provide a dedicated fast path.
#[cfg(windows)]
pub fn open_sequential_disk_file(path: &Path) -> Option<io::Result<File>> {
    Some(crate::dir_enum::open_sequential_disk_file(path))
}

#[cfg(not(windows))]
pub fn open_sequential_disk_file(_path: &Path) -> Option<io::Result<File>> {
    None
}

#[cfg(windows)]
mod win_nt {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::mem::{offset_of, size_of, size_of_val};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle};
    use std::path::Path;
    use std::slice;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{CloseHandle, ERROR_DIRECTORY, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        GetFileType, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FULL_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    };

    use super::{DirVisitEvent, LocalDirRecord, VisitOutcome};
    use crate::dir_enum::is_bulk_query_unsupported;

    type NtStatus = i32;
    type Ulong = u32;
    type Ushort = u16;
    type AccessMask = u32;

    const STATUS_NO_MORE_FILES: NtStatus = 0x8000_0006_u32 as i32;
    const FILE_READ_DATA: AccessMask = 0x0001;
    const SYNCHRONIZE: AccessMask = 0x0010_0000;
    const FILE_SHARE_ALL: Ulong = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
    const FILE_DIRECTORY_FILE: Ulong = 0x0000_0001;
    const FILE_SEQUENTIAL_ONLY: Ulong = 0x0000_0004;
    const FILE_SYNCHRONOUS_IO_NONALERT: Ulong = 0x0000_0020;
    const FILE_NON_DIRECTORY_FILE: Ulong = 0x0000_0040;
    const FILE_OPEN_FOR_BACKUP_INTENT: Ulong = 0x0000_4000;
    const OBJ_CASE_INSENSITIVE: Ulong = 0x0000_0040;
    const FILE_FULL_DIRECTORY_INFORMATION: u32 = 2;
    const NAME_SURROGATE: u32 = 0x2000_0000;

    /// 64 KiB recycled per-thread query buffer: measured optimal on Windows
    /// NTFS (larger buffers still issue the same number of kernel queries for
    /// `FileFullDirectoryInformation` while thrashing CPU caches).
    const QUERY_BUFFER_BYTES: usize = 64 * 1024;
    const QUERY_BUFFER_WORDS: usize = QUERY_BUFFER_BYTES / 8;

    thread_local! {
        static NT_DIR_BUFFER: RefCell<Option<Vec<u64>>> = const { RefCell::new(None) };
    }

    fn take_query_buffer() -> Vec<u64> {
        NT_DIR_BUFFER
            .with(|slot| slot.borrow_mut().take())
            .unwrap_or_else(|| vec![0u64; QUERY_BUFFER_WORDS])
    }

    fn recycle_query_buffer(buf: Vec<u64>) {
        if buf.len() == QUERY_BUFFER_WORDS {
            let _ = NT_DIR_BUFFER.try_with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.is_none() {
                    *slot = Some(buf);
                }
            });
        }
    }

    #[repr(C)]
    struct UnicodeString {
        length: Ushort,
        maximum_length: Ushort,
        buffer: *mut u16,
    }

    #[repr(C)]
    struct ObjectAttributes {
        length: Ulong,
        root_directory: *mut c_void,
        object_name: *mut UnicodeString,
        attributes: Ulong,
        security_descriptor: *mut c_void,
        security_quality_of_service: *mut c_void,
    }

    #[repr(C)]
    struct IoStatusBlock {
        status: NtStatus,
        information: usize,
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtOpenFile(
            file_handle: *mut *mut c_void,
            desired_access: AccessMask,
            object_attributes: *mut ObjectAttributes,
            io_status_block: *mut IoStatusBlock,
            share_access: Ulong,
            open_options: Ulong,
        ) -> NtStatus;
        fn NtQueryDirectoryFile(
            file_handle: *mut c_void,
            event: *mut c_void,
            apc_routine: *mut c_void,
            apc_context: *mut c_void,
            io_status_block: *mut IoStatusBlock,
            file_information: *mut c_void,
            length: Ulong,
            file_information_class: u32,
            return_single_entry: u8,
            file_name: *mut UnicodeString,
            restart_scan: u8,
        ) -> NtStatus;
        fn RtlNtStatusToDosError(status: NtStatus) -> Ulong;
    }

    pub(super) struct OwnedDirHandle(*mut c_void);

    // SAFETY: Win32/NT directory handles are process-global kernel objects and
    // safe to share across threads for independent `NtOpenFile(RootDirectory)`
    // opens; enumeration on a handle is only ever driven by its single owner.
    unsafe impl Send for OwnedDirHandle {}
    unsafe impl Sync for OwnedDirHandle {}

    impl OwnedDirHandle {
        pub(super) fn new(raw: *mut c_void) -> Self {
            Self(raw)
        }

        #[inline]
        pub(super) fn raw(&self) -> *mut c_void {
            self.0
        }
    }

    impl Drop for OwnedDirHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE.0 {
                // SAFETY: `self.0` is an exclusively owned valid Win32 handle.
                let _ = unsafe { CloseHandle(HANDLE(self.0)) };
            }
        }
    }

    fn ntstatus_to_io_error(status: NtStatus) -> io::Error {
        // SAFETY: pure status-code lookup in `ntdll`.
        let dos = unsafe { RtlNtStatusToDosError(status) };
        io::Error::from_raw_os_error(dos as i32)
    }

    pub(super) fn open_dir_path(path: &Path, known_dir: bool) -> io::Result<OwnedDirHandle> {
        let access = if known_dir {
            FILE_LIST_DIRECTORY.0 | SYNCHRONIZE
        } else {
            FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE
        };
        let file = OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)?;
        if !known_dir && !file.metadata()?.is_dir() {
            return Err(io::Error::from_raw_os_error(ERROR_DIRECTORY.0 as i32));
        }
        Ok(OwnedDirHandle::new(file.into_raw_handle()))
    }

    pub(super) fn open_dir_relative(
        parent: *mut c_void,
        name_wide: &[u16],
    ) -> io::Result<OwnedDirHandle> {
        let byte_len = name_wide
            .len()
            .checked_mul(2)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "name too long"))?;
        let mut us = UnicodeString {
            length: byte_len,
            maximum_length: byte_len,
            buffer: name_wide.as_ptr().cast_mut(),
        };
        let mut oa = ObjectAttributes {
            length: size_of::<ObjectAttributes>() as Ulong,
            root_directory: parent,
            object_name: &mut us,
            attributes: OBJ_CASE_INSENSITIVE,
            security_descriptor: std::ptr::null_mut(),
            security_quality_of_service: std::ptr::null_mut(),
        };
        let mut iosb = IoStatusBlock {
            status: 0,
            information: 0,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `parent` is a live directory handle for the duration of this
        // call, `us` points to `name_wide`, and `oa`/`iosb`/`handle` are valid
        // stack locations.
        let status = unsafe {
            NtOpenFile(
                &mut handle,
                FILE_LIST_DIRECTORY.0 | SYNCHRONIZE,
                &mut oa,
                &mut iosb,
                FILE_SHARE_ALL,
                FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
            )
        };
        if status < 0 {
            return Err(ntstatus_to_io_error(status));
        }
        Ok(OwnedDirHandle::new(handle))
    }

    pub(super) fn open_file_relative(parent: *mut c_void, name_wide: &[u16]) -> io::Result<File> {
        let byte_len = name_wide
            .len()
            .checked_mul(2)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "name too long"))?;
        let mut us = UnicodeString {
            length: byte_len,
            maximum_length: byte_len,
            buffer: name_wide.as_ptr().cast_mut(),
        };
        let mut oa = ObjectAttributes {
            length: size_of::<ObjectAttributes>() as Ulong,
            root_directory: parent,
            object_name: &mut us,
            attributes: OBJ_CASE_INSENSITIVE,
            security_descriptor: std::ptr::null_mut(),
            security_quality_of_service: std::ptr::null_mut(),
        };
        let mut iosb = IoStatusBlock {
            status: 0,
            information: 0,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `parent` is a live directory handle, `us` points to valid
        // UTF-16 memory, and all out-pointers are valid stack slots.
        let status = unsafe {
            NtOpenFile(
                &mut handle,
                FILE_READ_DATA | SYNCHRONIZE,
                &mut oa,
                &mut iosb,
                FILE_SHARE_ALL,
                FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_SEQUENTIAL_ONLY,
            )
        };
        if status < 0 {
            return Err(ntstatus_to_io_error(status));
        }
        // SAFETY: `NtOpenFile` succeeded and returned an owned kernel handle.
        let file = unsafe { File::from_raw_handle(handle) };
        // SAFETY: `file` owns a valid open Win32 handle.
        let kind = unsafe { GetFileType(HANDLE(file.as_raw_handle())) };
        if kind != FILE_TYPE_DISK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular disk file",
            ));
        }
        Ok(file)
    }

    pub(super) fn visit_dir_handle(
        handle: *mut c_void,
        cancel: &AtomicBool,
        mut on_event: impl FnMut(DirVisitEvent<'_>),
    ) -> io::Result<VisitOutcome> {
        let mut buffer = take_query_buffer();
        let mut queries = 0usize;
        let mut iosb = IoStatusBlock {
            status: 0,
            information: 0,
        };
        let result = loop {
            if cancel.load(Ordering::Relaxed) {
                break Ok(VisitOutcome::Done);
            }
            let restart = u8::from(queries == 0);
            queries += 1;
            // SAFETY: `handle` is valid and `buffer` is an exclusively owned
            // 8-byte-aligned buffer of `QUERY_BUFFER_BYTES` bytes.
            let status = unsafe {
                NtQueryDirectoryFile(
                    handle,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut iosb,
                    buffer.as_mut_ptr().cast(),
                    QUERY_BUFFER_BYTES as Ulong,
                    FILE_FULL_DIRECTORY_INFORMATION,
                    0,
                    std::ptr::null_mut(),
                    restart,
                )
            };
            if status == STATUS_NO_MORE_FILES {
                break Ok(VisitOutcome::Done);
            }
            if status < 0 {
                let err = ntstatus_to_io_error(status);
                if queries == 1 && is_bulk_query_unsupported(&err) {
                    break Ok(VisitOutcome::Fallback);
                }
                break Err(err);
            }
            if iosb.information == 0 {
                break Ok(VisitOutcome::Done);
            }
            const NAME_OFFSET: usize = offset_of!(FILE_FULL_DIR_INFO, FileName);
            // A 1-character UTF-16 filename occupies `NAME_OFFSET + 2` bytes
            // (70 bytes), which is smaller than `size_of::<FILE_FULL_DIR_INFO>()`
            // (72 bytes, due to 8-byte struct alignment padding). `iosb.information`
            // does not include trailing padding after the final record, so bounds
            // checks against `valid_bytes` must use `MIN_RECORD_BYTES`, while the
            // backing `buffer` (64 KiB, multiple of 8) always holds full 72-byte
            // headers at any 8-byte-aligned offset where `remaining_bytes >= 70`.
            const MIN_RECORD_BYTES: usize = NAME_OFFSET + 2;
            let valid_bytes = iosb.information.min(size_of_val(buffer.as_slice()));
            let mut offset_words = 0usize;
            while offset_words
                .checked_mul(8)
                .and_then(|b| b.checked_add(MIN_RECORD_BYTES))
                .is_some_and(|end| end <= valid_bytes)
            {
                let slice_words = &buffer[offset_words..];
                if size_of_val(slice_words) < size_of::<FILE_FULL_DIR_INFO>() {
                    break;
                }
                let remaining_bytes = valid_bytes.saturating_sub(offset_words * 8);
                // SAFETY: `slice_words` is 8-byte aligned, has at least
                // `size_of::<FILE_FULL_DIR_INFO>()` backing bytes, and holds at
                // least the full fixed `NAME_OFFSET` header written by the kernel.
                let header = unsafe { &*slice_words.as_ptr().cast::<FILE_FULL_DIR_INFO>() };
                let next = header.NextEntryOffset as usize;
                let limit = if next == 0 {
                    remaining_bytes
                } else {
                    if !next.is_multiple_of(8)
                        || next > remaining_bytes.saturating_sub(MIN_RECORD_BYTES)
                    {
                        break;
                    }
                    next
                };
                let name_bytes = header.FileNameLength as usize;
                if name_bytes == 0
                    || !name_bytes.is_multiple_of(2)
                    || NAME_OFFSET
                        .checked_add(name_bytes)
                        .is_none_or(|end| end > limit)
                {
                    break;
                }
                // SAFETY: `FileName` is u16-aligned and its entire byte range
                // was bounds-checked against `limit <= valid_bytes`.
                let name_wide = unsafe {
                    slice::from_raw_parts(
                        slice_words
                            .as_ptr()
                            .cast::<u8>()
                            .add(NAME_OFFSET)
                            .cast::<u16>(),
                        name_bytes / 2,
                    )
                };
                if !matches!(name_wide, [0x002E] | [0x002E, 0x002E]) {
                    let attrs = header.FileAttributes;
                    let is_reparse_surrogate = attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
                        && header.EaSize & NAME_SURROGATE != 0;
                    let is_dir = !is_reparse_surrogate && (attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0);
                    let size = u64::try_from(header.EndOfFile).unwrap_or(0);
                    on_event(DirVisitEvent::Record(LocalDirRecord {
                        name_wide,
                        size,
                        mtime: filetime_secs(header.LastWriteTime),
                        is_dir,
                        is_hidden: attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0,
                        is_readonly: attrs & FILE_ATTRIBUTE_READONLY.0 != 0,
                        is_system: attrs & FILE_ATTRIBUTE_SYSTEM.0 != 0,
                        is_reparse_surrogate,
                        is_online_only: crate::online_only::attributes_say_online_only(attrs),
                    }));
                }
                if next == 0 {
                    break;
                }
                offset_words += next / 8;
            }
            on_event(DirVisitEvent::BatchEnd);
        };
        recycle_query_buffer(buffer);
        result
    }

    #[inline]
    fn filetime_secs(ticks: i64) -> Option<i64> {
        const WINDOWS_EPOCH_OFFSET_SECS: u64 = 11_644_473_600;
        let ticks = u64::try_from(ticks).ok()?;
        let secs = (ticks / 10_000_000).checked_sub(WINDOWS_EPOCH_OFFSET_SECS)?;
        i64::try_from(secs).ok()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::windows::ffi::OsStrExt;

    #[test]
    fn relative_dir_and_file_handles_read_exact_entries() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let sub = dir.path().join("alpha");
        std::fs::create_dir(&sub)?;
        std::fs::write(sub.join("note.txt"), b"hello-nt")?;
        std::fs::write(dir.path().join("top.bin"), b"12345")?;

        let root_handle =
            LocalDirHandle::open(dir.path(), false)?.expect("Windows always opens LocalDirHandle");
        let cancel = AtomicBool::new(false);
        let mut names = Vec::new();
        let mut batches = 0usize;
        let mut sub_wide: Option<Vec<u16>> = None;
        let outcome = visit_local_dir_handle(&root_handle, &cancel, |event| match event {
            DirVisitEvent::Record(rec) => {
                let s = rec.to_arc_os_str().to_string_lossy().into_owned();
                if rec.is_dir && s == "alpha" {
                    sub_wide = Some(rec.name_wide.to_vec());
                }
                names.push((s, rec.is_dir, rec.size));
            }
            DirVisitEvent::BatchEnd => batches += 1,
        })?;
        assert_eq!(outcome, VisitOutcome::Done);
        assert!(batches >= 1);
        names.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            names,
            vec![
                ("alpha".to_owned(), true, 0),
                ("top.bin".to_owned(), false, 5),
            ]
        );

        let sub_handle = root_handle.open_subdir(sub_wide.as_deref().expect("alpha subdir"))?;
        let note_wide: Vec<u16> = OsStr::new("note.txt").encode_wide().collect();
        let mut file = sub_handle
            .open_sequential_disk_file(&note_wide)
            .expect("Windows fast file open")?;
        let mut content = Vec::new();
        file.read_to_end(&mut content)?;
        assert_eq!(content, b"hello-nt");

        Ok(())
    }

    /// Regression: `iosb.information` omits trailing alignment padding on the
    /// final record, so a 1-character trailing entry (e.g. `c`, 70 bytes <
    /// `size_of::<FILE_FULL_DIR_INFO>()` = 72 bytes) must never truncate the
    /// final two entries in a directory.
    #[test]
    fn single_char_trailing_entries_are_never_truncated() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        for name in ["a", "b", "c"] {
            std::fs::create_dir(dir.path().join(name))?;
        }
        let handle =
            LocalDirHandle::open(dir.path(), false)?.expect("Windows always opens LocalDirHandle");
        let cancel = AtomicBool::new(false);
        let mut names = Vec::new();
        let outcome = visit_local_dir_handle(&handle, &cancel, |event| {
            if let DirVisitEvent::Record(rec) = event {
                names.push(rec.to_arc_os_str().to_string_lossy().into_owned());
            }
        })?;
        assert_eq!(outcome, VisitOutcome::Done);
        names.sort();
        assert_eq!(names, vec!["a", "b", "c"]);
        Ok(())
    }
}
