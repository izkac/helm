//! The platform's own file copy, driven from a progress callback.
//!
//! Windows: `CopyFileExW`, which copies inside the I/O manager (and offloads
//! to the storage stack where it can), carries the source's attributes and
//! last-write time onto the copy, and reports progress through a routine that
//! may cancel the copy. Windows-only: other platforms have their own
//! in-kernel paths in the VFS crate.

use std::io;
use std::path::Path;

/// How a [`copy_file`] call ended when the platform did not report an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeCopyOutcome {
    /// `destination` holds the complete copy.
    Completed {
        /// Bytes of the file's main data stream.
        bytes: u64,
    },
    /// The progress callback answered `false`. The platform removed the
    /// partially written destination; nothing was left at that name.
    Cancelled,
}

/// Copy `source` to a new file at `destination` with the platform mechanism.
///
/// `destination` must not exist: the copy fails with
/// [`io::ErrorKind::AlreadyExists`] rather than replacing anything.
/// `on_progress` receives the cumulative bytes transferred each time the
/// platform reports a chunk; answering `false` cancels the copy, which then
/// returns [`NativeCopyOutcome::Cancelled`]. Verbatim (`\\?\`) paths are
/// passed through as given, so long paths work when the caller uses them.
///
/// A panic in `on_progress` cancels the copy and resumes unwinding once the
/// platform call has returned, rather than unwinding through it.
pub fn copy_file(
    source: &Path,
    destination: &Path,
    on_progress: &mut dyn FnMut(u64) -> bool,
) -> io::Result<NativeCopyOutcome> {
    windows_impl::copy_file(source, destination, on_progress)
}

/// Is `path` on a local fixed drive named by a drive letter (`C:\…`,
/// `\\?\C:\…`) — the only drive kind the small-file read + write cut-over was
/// measured on? Removable and RAM drives answer `false` and keep `CopyFileExW`.
///
/// `false` for a UNC path (`\\server\share\…`, `\\?\UNC\server\share\…`), a
/// drive letter mapped to a share (`DRIVE_REMOTE`), and anything whose volume
/// is not named by a letter (volume-GUID and device paths, relative paths).
/// On a network volume `CopyFileExW` can hand the copy to the server (SMB
/// copy offload) instead of pulling the bytes through this machine, so a
/// caller choosing between it and its own read + write must keep it there;
/// answering `false` whenever the volume is not known to be local keeps the
/// platform mechanism by default. The drive type is asked once per letter per
/// process.
pub fn is_local_drive_path(path: &Path) -> bool {
    drive_letter(path).is_some_and(drive_is_local)
}

/// The drive letter a path names, upper-cased, if it names one.
pub(crate) fn drive_letter(path: &Path) -> Option<u8> {
    use std::path::{Component, Prefix};

    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(letter.to_ascii_uppercase())
            }
            _ => None,
        },
        _ => None,
    }
}

/// Per drive letter: 0 not asked yet, 1 local, 2 not local.
static DRIVE_LOCALITY: [std::sync::atomic::AtomicU8; 26] =
    [const { std::sync::atomic::AtomicU8::new(0) }; 26];

fn drive_is_local(letter: u8) -> bool {
    use std::sync::atomic::Ordering;

    // `GetDriveTypeW` answers (stable Win32 ABI values).
    const DRIVE_FIXED: u32 = 3;

    let Some(slot) = letter
        .checked_sub(b'A')
        .and_then(|index| DRIVE_LOCALITY.get(usize::from(index)))
    else {
        return false;
    };
    match slot.load(Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: `root` is a live NUL-terminated UTF-16 root path; the call
    // only reads it.
    let kind = unsafe {
        windows::Win32::Storage::FileSystem::GetDriveTypeW(windows::core::PCWSTR(root.as_ptr()))
    };
    let local = kind == DRIVE_FIXED;
    slot.store(if local { 1 } else { 2 }, Ordering::Relaxed);
    local
}

mod windows_impl {
    use std::any::Any;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::Path;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CopyFileExW, COPYPROGRESSROUTINE_PROGRESS, COPY_FILE_FAIL_IF_EXISTS,
        LPPROGRESS_ROUTINE_CALLBACK_REASON, PROGRESS_CANCEL, PROGRESS_CONTINUE,
    };

    use super::NativeCopyOutcome;

    /// State the progress routine reaches through `lpData`.
    struct Progress<'a> {
        on_progress: &'a mut dyn FnMut(u64) -> bool,
        cancelled: bool,
        /// Bytes of stream 1, the unnamed data stream.
        main_stream: u64,
        panic: Option<Box<dyn Any + Send>>,
    }

    pub(super) fn copy_file(
        source: &Path,
        destination: &Path,
        on_progress: &mut dyn FnMut(u64) -> bool,
    ) -> io::Result<NativeCopyOutcome> {
        let source = wide(source);
        let destination = wide(destination);
        let mut progress = Progress {
            on_progress,
            cancelled: false,
            main_stream: 0,
            panic: None,
        };
        // SAFETY: both paths are live NUL-terminated UTF-16 buffers. `lpData`
        // points at `progress`, which outlives the call; the routine is only
        // invoked synchronously on this thread, during `CopyFileExW`.
        let copied = unsafe {
            CopyFileExW(
                PCWSTR(source.as_ptr()),
                PCWSTR(destination.as_ptr()),
                Some(routine),
                Some(
                    std::ptr::from_mut(&mut progress)
                        .cast::<c_void>()
                        .cast_const(),
                ),
                None,
                COPY_FILE_FAIL_IF_EXISTS,
            )
        };
        if let Some(payload) = progress.panic.take() {
            std::panic::resume_unwind(payload);
        }
        if progress.cancelled {
            // `PROGRESS_CANCEL` makes the platform delete the partial copy;
            // the error it returns (`ERROR_REQUEST_ABORTED`) says only that.
            return Ok(NativeCopyOutcome::Cancelled);
        }
        match copied {
            Ok(()) => Ok(NativeCopyOutcome::Completed {
                bytes: progress.main_stream,
            }),
            Err(error) => Err(io_error(&error)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe extern "system" fn routine(
        _total_file_size: i64,
        total_bytes_transferred: i64,
        _stream_size: i64,
        stream_bytes_transferred: i64,
        stream_number: u32,
        _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _source: HANDLE,
        _destination: HANDLE,
        data: *const c_void,
    ) -> COPYPROGRESSROUTINE_PROGRESS {
        // SAFETY: `data` is the `Progress` passed to `CopyFileExW` above,
        // exclusively borrowed for the duration of that call.
        let progress = unsafe { &mut *data.cast_mut().cast::<Progress<'_>>() };
        if stream_number == 1 {
            progress.main_stream = u64::try_from(stream_bytes_transferred).unwrap_or(0);
        }
        let transferred = u64::try_from(total_bytes_transferred).unwrap_or(0);
        match catch_unwind(AssertUnwindSafe(|| (progress.on_progress)(transferred))) {
            Ok(true) => PROGRESS_CONTINUE,
            Ok(false) => {
                progress.cancelled = true;
                PROGRESS_CANCEL
            }
            Err(payload) => {
                progress.panic = Some(payload);
                progress.cancelled = true;
                PROGRESS_CANCEL
            }
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// Map a failed call back onto the Win32 error it carries, so callers see
    /// the same [`io::ErrorKind`] a `std::fs` call would have produced.
    fn io_error(error: &windows::core::Error) -> io::Error {
        // `HRESULT_FROM_WIN32`: facility 7 with the Win32 code in the low word.
        let code = error.code().0 as u32;
        if code & 0xFFFF_0000 == 0x8007_0000 {
            io::Error::from_raw_os_error((code & 0xFFFF) as i32)
        } else {
            io::Error::other(error.message())
        }
    }
}

#[cfg(test)]
mod locality_tests {
    use super::*;

    #[test]
    fn unc_and_letterless_paths_are_not_local_drives() {
        for path in [
            r"\\server\share\file.bin",
            r"\\?\UNC\server\share\file.bin",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\file.bin",
            r"\\.\PhysicalDrive0",
            r"relative\file.bin",
        ] {
            assert!(!is_local_drive_path(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn drive_letters_are_read_from_plain_and_verbatim_paths() {
        assert_eq!(drive_letter(Path::new(r"c:\dir\file.bin")), Some(b'C'));
        assert_eq!(drive_letter(Path::new(r"\\?\D:\dir\file.bin")), Some(b'D'));
        assert_eq!(drive_letter(Path::new(r"\\?\UNC\server\share")), None);
    }

    #[test]
    fn the_system_drive_is_a_local_drive_in_both_spellings() {
        let system = std::env::var("SystemDrive").expect("SystemDrive is set on Windows");
        let plain = format!(r"{system}\Windows");
        let verbatim = format!(r"\\?\{plain}");
        assert!(is_local_drive_path(Path::new(&plain)), "{plain}");
        assert!(is_local_drive_path(Path::new(&verbatim)), "{verbatim}");
    }
}
