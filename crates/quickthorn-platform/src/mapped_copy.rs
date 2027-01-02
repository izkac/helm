//! Copy a large file by letting Windows read the source straight into the
//! memory pages of the new file, with several threads.
//!
//! `CopyFileExW` moves the bytes with one thread, and waits for the drive once
//! about a gigabyte of them is not written yet. Here each byte is moved once as
//! well, but by several threads, and Windows writes the pages on its own time.
//! The copy is on the drive no sooner; the caller is free sooner.
//!
//! No Rust code touches the mapped memory. Windows fills it inside `ReadFile`,
//! so a drive that fails is an error of that call and not an exception.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    ReOpenFile, ReadFile, DELETE, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS,
    PAGE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::IO::OVERLAPPED;

use crate::file_attrs::FileFacts;

/// Smallest file worth the threads.
const SMALLEST: u64 = 16 * 1024 * 1024;

/// Part of the new file one thread maps and fills at a time. 4 MiB was slower
/// for one large file, 64 MiB for several.
const PIECE: u64 = 16 * 1024 * 1024;

/// Bytes per read, and so how soon a cancel is noticed.
const CHUNK: usize = 1024 * 1024;

/// Threads of all copies in this process together. Measured with 4, 6 and 8.
const MOST_THREADS: usize = 8;

/// How a [`copy`] that was possible ended.
#[derive(Debug)]
pub enum MappedCopy {
    /// The complete copy, with the source's time and flags, still open. It can
    /// be renamed through this handle; until it is closed nobody else can write
    /// to the file. Opening a large new file anew makes Windows pause.
    Complete(File),
    /// The progress callback answered `false`. Nothing was left.
    Cancelled,
}

/// Whether [`copy`] suits `file`: it is large, and its bytes, time and flags
/// are all there is to it.
pub fn worth_it(file: &File, metadata: &Metadata) -> bool {
    cfg!(target_pointer_width = "64")
        && metadata.len() >= SMALLEST
        && crate::locked_file::is_plain(file, metadata)
}

/// Copy `source` to a new file at `destination`, both on local drives.
///
/// `on_progress` is called on this thread with the bytes copied so far and
/// cancels with `false`. `None` when it cannot be done this way, for whatever
/// reason, with nothing left at `destination`: too little free memory, a drive
/// that is not NTFS, a name that is taken, an error. The ordinary copy can then
/// be tried, and tells what is wrong.
pub fn copy(
    source: &File,
    metadata: &Metadata,
    destination: &Path,
    on_progress: &mut dyn FnMut(u64) -> bool,
) -> Option<MappedCopy> {
    let _memory = Memory::reserve(metadata.len())?;
    let copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(destination)
        .ok()?;
    let result = fill(source, metadata, &copy, on_progress);
    if matches!(result, Ok(true)) {
        return Some(MappedCopy::Complete(copy));
    }
    let _ = crate::locked_file::delete_open(copy);
    result.is_ok().then_some(MappedCopy::Cancelled)
}

/// `false` when cancelled.
fn fill(
    source: &File,
    metadata: &Metadata,
    copy: &File,
    on_progress: &mut dyn FnMut(u64) -> bool,
) -> io::Result<bool> {
    // The folder passes these on to new files.
    const SPECIAL: u32 = FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_ENCRYPTED;
    if copy.metadata()?.file_attributes() & SPECIAL != 0
        || crate::fs_no_follow::volume_file_system(copy)? != "NTFS"
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let length = metadata.len();
    // Reserves the space, so a full drive is noticed here.
    copy.set_len(length)?;

    let job = Job {
        section: section(copy)?,
        length,
        next: AtomicU64::new(0),
        done: AtomicU64::new(0),
        stop: AtomicBool::new(false),
    };
    let threads = Threads::take();
    let mut cancelled = false;
    let mut reported = 0;
    std::thread::scope(|scope| {
        let helpers: Vec<_> = (0..threads.helpers.min(job.pieces() - 1))
            .map_while(|_| {
                // Calls on one handle wait for each other.
                let source = reopen(source).ok()?;
                let job = &job;
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || job.run(&source, &mut |_| true))
                    .ok()
            })
            .collect();
        let mut result = job.run(source, &mut |done| {
            reported = done;
            cancelled = !on_progress(done);
            !cancelled
        });
        for helper in helpers {
            let helped = helper
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("a copy thread failed")));
            result = result.and(helped);
        }
        result
    })?;
    // Another thread may have copied the last bytes.
    if cancelled || reported < length && !on_progress(length) {
        return Ok(false);
    }
    drop(job);
    if source.metadata()?.len() != length {
        return Err(io::Error::other("the source changed its size"));
    }
    // As with `CopyFileExW`, a drive that refuses them does not fail the copy.
    // Set once nothing is mapped any more, so that writing the pages later does
    // not count as a change.
    let _ = FileFacts::of(metadata).apply(copy);
    Ok(true)
}

/// What the threads of one copy share.
struct Job {
    section: OwnedHandle,
    length: u64,
    /// Start of the next piece nobody has taken.
    next: AtomicU64,
    done: AtomicU64,
    stop: AtomicBool,
}

impl Job {
    fn pieces(&self) -> usize {
        usize::try_from(self.length.div_ceil(PIECE)).unwrap_or(usize::MAX)
    }

    /// Fill pieces until none is left, one thread fails or `step` is `false`.
    fn run(&self, source: &File, step: &mut dyn FnMut(u64) -> bool) -> io::Result<()> {
        while !self.stop.load(Ordering::Relaxed) {
            let start = self.next.fetch_add(PIECE, Ordering::Relaxed);
            if start >= self.length {
                break;
            }
            if let Err(error) = self.piece(source, start, step) {
                self.stop.store(true, Ordering::Relaxed);
                return Err(error);
            }
        }
        Ok(())
    }

    fn piece(
        &self,
        source: &File,
        start: u64,
        step: &mut dyn FnMut(u64) -> bool,
    ) -> io::Result<()> {
        let size = usize::try_from(PIECE.min(self.length - start))
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let view = View::new(&self.section, start, size)?;
        let mut filled = 0;
        while filled < size && !self.stop.load(Ordering::Relaxed) {
            let read = view.read(source, start + filled as u64, filled)?;
            filled += read;
            let done = self.done.fetch_add(read as u64, Ordering::Relaxed) + read as u64;
            if !step(done) {
                self.stop.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }
}

/// The whole of `file` as memory that can be mapped.
fn section(file: &File) -> io::Result<OwnedHandle> {
    // SAFETY: the handle is open; no name or security is passed.
    let handle = unsafe {
        CreateFileMappingW(
            file.as_raw_handle(),
            std::ptr::null(),
            PAGE_READWRITE,
            0,
            0,
            std::ptr::null(),
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// A second, independent handle on the same open file.
fn reopen(file: &File) -> io::Result<File> {
    // SAFETY: the handle is open.
    let handle = unsafe {
        ReOpenFile(
            file.as_raw_handle(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// A mapped part of the new file.
struct View {
    address: MEMORY_MAPPED_VIEW_ADDRESS,
    size: usize,
}

impl View {
    /// `start` must be a multiple of 64 KiB, which [`PIECE`] is.
    fn new(section: &OwnedHandle, start: u64, size: usize) -> io::Result<Self> {
        // SAFETY: the section is open. Windows refuses a part outside it.
        let address = unsafe {
            MapViewOfFile(
                section.as_raw_handle(),
                FILE_MAP_WRITE,
                (start >> 32) as u32,
                start as u32,
                size,
            )
        };
        if address.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { address, size })
    }

    /// Read up to [`CHUNK`] bytes of `source` from `offset` to `at` in this view.
    fn read(&self, source: &File, offset: u64, at: usize) -> io::Result<usize> {
        let want = CHUNK.min(self.size - at);
        let mut read = 0u32;
        let mut position = OVERLAPPED::default();
        position.Anonymous.Anonymous.Offset = offset as u32;
        position.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        // SAFETY: `at + want` is inside the view, which stays mapped for this
        // synchronous call, and no reference to its memory exists.
        let answered = unsafe {
            ReadFile(
                source.as_raw_handle(),
                self.address.Value.cast::<u8>().add(at),
                want as u32,
                &mut read,
                &mut position,
            )
        };
        if answered == 0 {
            return Err(io::Error::last_os_error());
        }
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(read as usize)
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: mapped by `new` and not used afterwards.
        unsafe { UnmapViewOfFile(self.address) };
    }
}

/// Memory the copies that are running may still fill.
static RESERVED: AtomicU64 = AtomicU64::new(0);

/// Room for one whole file in memory that is free. Windows holds back a program
/// that writes too much the ordinary way, but not one that fills mapped pages,
/// so all running copies together may take half of the free memory.
struct Memory(u64);

impl Memory {
    fn reserve(bytes: u64) -> Option<Self> {
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: the record is live and carries its own size.
        if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
            return None;
        }
        RESERVED
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |reserved| {
                let all = reserved.checked_add(bytes)?;
                (all <= status.ullAvailPhys / 2).then_some(all)
            })
            .is_ok()
            .then(|| Self(bytes))
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        RESERVED.fetch_sub(self.0, Ordering::Relaxed);
    }
}

/// Helper threads of all running copies.
static HELPERS: AtomicUsize = AtomicUsize::new(0);

/// The helper threads one copy may start besides the thread it runs on. Several
/// large files at once share them.
struct Threads {
    helpers: usize,
}

impl Threads {
    fn take() -> Self {
        let most = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(MOST_THREADS)
            - 1;
        let mut helpers = 0;
        let _ = HELPERS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
            helpers = most.saturating_sub(used);
            Some(used + helpers)
        });
        Self { helpers }
    }
}

impl Drop for Threads {
    fn drop(&mut self) {
        HELPERS.fetch_sub(self.helpers, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const MIB: usize = 1024 * 1024;

    fn source(dir: &Path, length: usize) -> (File, Vec<u8>) {
        let bytes: Vec<u8> = (0..length)
            .map(|at| (at ^ (at >> 11) ^ (at >> 20)) as u8)
            .collect();
        let path = dir.join("source");
        std::fs::write(&path, &bytes).unwrap();
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
        (File::open(path).unwrap(), bytes)
    }

    fn on_ntfs(file: &File) -> bool {
        let known = crate::fs_no_follow::volume_file_system(file).is_ok_and(|name| name == "NTFS");
        if !known {
            eprintln!("the temporary folder is not on NTFS");
        }
        known
    }

    #[test]
    fn a_copy_has_the_same_bytes_and_time_also_once_it_is_on_the_drive() {
        let dir = tempfile::tempdir().unwrap();
        // Ends inside a chunk, a page and a piece.
        for length in [16 * MIB, 53 * MIB + 4097, 32 * MIB + 1] {
            let (from, bytes) = source(dir.path(), length);
            if !on_ntfs(&from) {
                return;
            }
            let metadata = from.metadata().unwrap();
            assert!(worth_it(&from, &metadata));
            let to = dir.path().join("copy");
            let mut seen = Vec::new();
            let done = copy(&from, &metadata, &to, &mut |done| {
                seen.push(done);
                true
            });
            let Some(MappedCopy::Complete(file)) = done else {
                panic!("not copied: {done:?}");
            };
            assert!(seen.is_sorted_by(|a, b| a < b), "{seen:?}");
            assert_eq!(seen.last(), Some(&(length as u64)));
            file.sync_all().unwrap();
            drop(file);
            assert!(std::fs::read(&to).unwrap() == bytes);
            let now = std::fs::metadata(&to).unwrap();
            assert_eq!(now.modified().unwrap(), metadata.modified().unwrap());
            std::fs::remove_file(to).unwrap();
        }
    }

    #[test]
    fn a_cancel_a_taken_name_and_a_source_cut_short_leave_nothing_new() {
        let dir = tempfile::tempdir().unwrap();
        let (from, _) = source(dir.path(), 40 * MIB);
        if !on_ntfs(&from) {
            return;
        }
        let metadata = from.metadata().unwrap();
        let to = dir.path().join("copy");

        let done = copy(&from, &metadata, &to, &mut |_| false);
        assert!(matches!(done, Some(MappedCopy::Cancelled)), "{done:?}");
        assert!(!to.exists());

        std::fs::write(&to, b"taken").unwrap();
        assert!(copy(&from, &metadata, &to, &mut |_| true).is_none());
        assert_eq!(std::fs::read(&to).unwrap(), b"taken");
        std::fs::remove_file(&to).unwrap();

        let path = dir.path().join("source");
        let shorter = OpenOptions::new().write(true).open(path).unwrap();
        shorter.set_len(20 * MIB as u64).unwrap();
        assert!(copy(&from, &metadata, &to, &mut |_| true).is_none());
        assert!(!to.exists());
    }

    #[test]
    fn small_files_and_files_that_hold_more_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (small, _) = source(dir.path(), 16 * MIB - 1);
        assert!(!worth_it(&small, &small.metadata().unwrap()));
        drop(small);
        let (marked, _) = source(dir.path(), 16 * MIB);
        if !on_ntfs(&marked) {
            return;
        }
        std::fs::write(dir.path().join("source:mark"), b"more").unwrap();
        assert!(!worth_it(&marked, &marked.metadata().unwrap()));
    }

    #[test]
    fn no_copy_takes_more_than_half_of_the_free_memory() {
        assert!(Memory::reserve(u64::MAX / 4).is_none());
        // What was refused is not held back from others.
        assert!(Memory::reserve(1).is_some());
    }
}
