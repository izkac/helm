//! Windows directory enumeration using batches of full directory records.

use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    slice,
    sync::Arc,
};

/// Default directory query batch size: 64 KiB.
///
/// Measured on Windows NTFS (135,320 entries): both 64 KiB and 1 MiB issue the
/// exact same 395 kernel queries (~325 ms vs ~329 ms), whereas allocating a
/// fresh 1 MiB zeroed buffer per open causes gigabytes of `VirtualAlloc` +
/// zero-page fault churn across recursive scans of thousands of small folders.
const DEFAULT_BUFFER_BYTES: u32 = 64 * 1024;
const DEFAULT_BUFFER_WORDS: usize = DEFAULT_BUFFER_BYTES as usize / 8;
const MAX_RECYCLED_BUFFERS_PER_THREAD: usize = 2;

thread_local! {
    static RECYCLED_BUFFERS: RefCell<Vec<Vec<u64>>> = const { RefCell::new(Vec::new()) };
}

fn take_default_buffer() -> Vec<u64> {
    let mut buf = RECYCLED_BUFFERS
        .with(|pool| pool.borrow_mut().pop())
        .unwrap_or_else(|| vec![0u64; DEFAULT_BUFFER_WORDS]);
    // Zero only the fixed header prefix so any un-queried inspection sees a
    // clean empty header without zeroing the full 64 KiB buffer.
    let header_words = size_of::<FILE_FULL_DIR_INFO>().div_ceil(8);
    for word in buf.iter_mut().take(header_words) {
        *word = 0;
    }
    buf
}

fn recycle_buffer(buffer: Vec<u64>) {
    if buffer.len() != DEFAULT_BUFFER_WORDS {
        return;
    }
    let _ = RECYCLED_BUFFERS.try_with(|pool| {
        let mut pool = pool.borrow_mut();
        if pool.len() < MAX_RECYCLED_BUFFERS_PER_THREAD {
            pool.push(buffer);
        }
    });
}

use windows::Win32::{
    Foundation::{ERROR_DIRECTORY, ERROR_NO_MORE_FILES, HANDLE, WIN32_ERROR},
    Storage::FileSystem::{
        FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandleEx,
        GetFileType, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_SEQUENTIAL_SCAN, FILE_FULL_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    },
};

/// Open an existing local disk file for sequential read-only scanning (such as
/// recursive content search). Uses `FILE_FLAG_SEQUENTIAL_SCAN` and verifies
/// `FILE_TYPE_DISK` via `GetFileType` without paying for a full
/// `GetFileInformationByHandle` metadata query.
pub fn open_sequential_disk_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
        .open(path)?;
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

/// Zero-allocation borrowed view of one native `FILE_FULL_DIR_INFO` record,
/// letting callers inspect attributes, size, and the raw UTF-16 filename before
/// paying for `Arc<OsStr>` conversion.
#[derive(Debug, Clone, Copy)]
pub struct RawRecordView<'a> {
    pub name_wide: &'a [u16],
    pub attributes: u32,
    pub reparse_tag: u32,
    pub size: u64,
    pub last_write: i64,
}

impl RawRecordView<'_> {
    /// Materialize this record into an owned [`RawDirEntry`].
    #[inline]
    pub fn to_raw_entry(&self) -> RawDirEntry {
        RawDirEntry {
            name: wide_to_arc_os_str(self.name_wide),
            attributes: self.attributes,
            reparse_tag: self.reparse_tag,
            size: self.size,
            last_write: self.last_write,
        }
    }
}

/// Metadata returned by the directory query itself.
#[derive(Debug)]
pub struct RawDirEntry {
    /// File name relative to the directory handle, allocated once directly as
    /// `Arc<OsStr>` so callers (`VfsName::from(Arc<OsStr>)`) avoid a second
    /// heap allocation per entry.
    pub name: Arc<OsStr>,
    /// Native file attribute bits.
    pub attributes: u32,
    /// Native reparse tag, or zero for an ordinary entry.
    pub reparse_tag: u32,
    /// Logical end-of-file size in bytes.
    pub size: u64,
    /// Last write time in 100 ns ticks since 1601-01-01 UTC.
    pub last_write: i64,
}

/// Whether the filesystem refused bulk enumeration. Apply only to an iterator
/// error with `reader.queries() == 1`. Open and later query errors propagate.
pub fn is_bulk_query_unsupported(error: &io::Error) -> bool {
    use windows::Win32::Foundation::{
        ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, WIN32_ERROR,
    };
    matches!(
        error.raw_os_error().map(|code| WIN32_ERROR(code as u32)),
        Some(ERROR_INVALID_FUNCTION | ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED)
    )
}

enum Position {
    Query,
    Record(usize), // Offset in u64 words.
    End,
}

/// Reads a directory in batches, preserving filesystem order.
pub struct BulkDirReader {
    file: File,
    buffer: Vec<u64>,
    position: Position,
    queries: usize,
}

impl BulkDirReader {
    /// Opens the directory synchronously. The first call to next issues the
    /// first query. A query error with queries() == 1 is a first-query failure.
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_with_buffer(path, None)
    }

    /// Opens with a custom batch size in bytes, a positive multiple of eight.
    pub fn with_buffer_size(path: &Path, bytes: u32) -> io::Result<Self> {
        if bytes == 0 || !bytes.is_multiple_of(8) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a positive multiple of eight bytes",
            ));
        }
        Self::open_with_buffer(path, Some(bytes))
    }

    fn open_with_buffer(path: &Path, custom_bytes: Option<u32>) -> io::Result<Self> {
        let file = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)?;
        if !file.metadata()?.is_dir() {
            return Err(io::Error::from_raw_os_error(ERROR_DIRECTORY.0 as i32));
        }
        let buffer = match custom_bytes {
            None | Some(DEFAULT_BUFFER_BYTES) => take_default_buffer(),
            Some(bytes) => vec![0; bytes as usize / 8],
        };
        Ok(Self {
            file,
            buffer,
            position: Position::Query,
            queries: 0,
        })
    }

    fn release_buffer(&mut self) {
        let buffer = std::mem::take(&mut self.buffer);
        recycle_buffer(buffer);
    }

    /// Number of directory queries issued, including EOF and failed queries.
    pub fn queries(&self) -> usize {
        self.queries
    }

    /// Reads the next full kernel batch of directory entries into `out` with
    /// at most one directory query syscall. Returns `Ok(true)` if one or more
    /// entries were appended, or `Ok(false)` at end-of-directory.
    pub fn next_batch(&mut self, out: &mut Vec<RawDirEntry>) -> io::Result<bool> {
        self.next_batch_into(out, Some)
    }

    /// Reads the next full kernel batch of directory entries, transforming and
    /// filtering each record directly into `out` with at most one directory
    /// query syscall and no intermediate `Vec<RawDirEntry>`. Returns `Ok(true)`
    /// if one or more mapped items were appended, or `Ok(false)` at EOF.
    pub fn next_batch_into<T>(
        &mut self,
        out: &mut Vec<T>,
        mut map: impl FnMut(RawDirEntry) -> Option<T>,
    ) -> io::Result<bool> {
        self.next_batch_raw_into(out, |view| map(view.to_raw_entry()))
    }

    /// Reads the next full kernel batch of directory records, exposing each
    /// borrowed [`RawRecordView`] before any filename allocation occurs.
    pub fn next_batch_raw_into<T>(
        &mut self,
        out: &mut Vec<T>,
        mut map: impl FnMut(RawRecordView<'_>) -> Option<T>,
    ) -> io::Result<bool> {
        let initial_len = out.len();
        while self.next_kernel_batch_raw_into(out, &mut map)? {
            if out.len() > initial_len {
                return Ok(true);
            }
        }
        Ok(out.len() > initial_len)
    }

    /// Executes at most one kernel directory query, mapping each record through
    /// `map` into `out`. Returns `Ok(true)` when a kernel batch was processed
    /// (even if `map` filtered out every record, so callers can observe
    /// cancellation and record progress) and `Ok(false)` at EOF.
    pub fn next_kernel_batch_raw_into<T>(
        &mut self,
        out: &mut Vec<T>,
        mut map: impl FnMut(RawRecordView<'_>) -> Option<T>,
    ) -> io::Result<bool> {
        loop {
            match std::mem::replace(&mut self.position, Position::End) {
                Position::End => {
                    self.release_buffer();
                    return Ok(false);
                }
                Position::Query => match self.query() {
                    Ok(Position::End) => {
                        self.release_buffer();
                        return Ok(false);
                    }
                    Ok(position) => self.position = position,
                    Err(error) => {
                        self.release_buffer();
                        return Err(error);
                    }
                },
                Position::Record(mut offset) => {
                    loop {
                        let (entry, next) = match parse_record_raw(&self.buffer[offset..]) {
                            Ok(record) => record,
                            Err(error) => {
                                self.release_buffer();
                                return Err(error);
                            }
                        };
                        if let Some(entry) = entry.and_then(&mut map) {
                            out.push(entry);
                        }
                        if next == 0 {
                            self.position = Position::Query;
                            break;
                        }
                        offset += next;
                    }
                    return Ok(true);
                }
            }
        }
    }

    /// Visit every remaining record in the directory with zero filename heap
    /// allocations unless the callback explicitly calls [`RawRecordView::to_raw_entry`].
    pub fn for_each_raw(&mut self, visit: impl FnMut(RawRecordView<'_>)) -> io::Result<()> {
        let never_cancel = std::sync::atomic::AtomicBool::new(false);
        self.for_each_raw_cancellable(&never_cancel, visit)
            .map(|_| ())
    }

    /// Like [`Self::for_each_raw`], checking `cancel` between every kernel
    /// directory batch so large or slow folders abort promptly. Returns
    /// `Ok(true)` when finished normally, or `Ok(false)` when cancelled.
    pub fn for_each_raw_cancellable(
        &mut self,
        cancel: &std::sync::atomic::AtomicBool,
        mut visit: impl FnMut(RawRecordView<'_>),
    ) -> io::Result<bool> {
        loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                self.release_buffer();
                return Ok(false);
            }
            match std::mem::replace(&mut self.position, Position::End) {
                Position::End => {
                    self.release_buffer();
                    return Ok(true);
                }
                Position::Query => match self.query() {
                    Ok(Position::End) => {
                        self.release_buffer();
                        return Ok(true);
                    }
                    Ok(position) => self.position = position,
                    Err(error) => {
                        self.release_buffer();
                        return Err(error);
                    }
                },
                Position::Record(mut offset) => loop {
                    let (entry, next) = match parse_record_raw(&self.buffer[offset..]) {
                        Ok(record) => record,
                        Err(error) => {
                            self.release_buffer();
                            return Err(error);
                        }
                    };
                    if let Some(entry) = entry {
                        visit(entry);
                    }
                    if next == 0 {
                        self.position = Position::Query;
                        break;
                    }
                    offset += next;
                },
            }
        }
    }

    fn query(&mut self) -> io::Result<Position> {
        let class = if self.queries == 0 {
            FileFullDirectoryRestartInfo
        } else {
            FileFullDirectoryInfo
        };
        self.queries += 1;
        // SAFETY: file owns the handle and the exclusively borrowed, aligned
        // buffer spans the specified number of bytes (a u32 at construction).
        let result = unsafe {
            GetFileInformationByHandleEx(
                HANDLE(self.file.as_raw_handle()),
                class,
                self.buffer.as_mut_ptr().cast(),
                size_of_val(self.buffer.as_slice()) as u32,
            )
        };
        match result {
            Ok(()) => Ok(Position::Record(0)),
            Err(error) => query_error(error),
        }
    }
}

fn query_error(error: windows::core::Error) -> io::Result<Position> {
    match WIN32_ERROR::from_error(&error) {
        Some(ERROR_NO_MORE_FILES) => Ok(Position::End),
        Some(code) => Err(io::Error::from_raw_os_error(code.0 as i32)),
        None => Err(io::Error::from(error)),
    }
}

fn invalid_record() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "malformed FILE_FULL_DIR_INFO record",
    )
}

/// Returns a borrowed record view (or `None` for `.` / `..`) and the distance
/// in words to its successor (zero at batch end).
fn parse_record_raw(words: &[u64]) -> io::Result<(Option<RawRecordView<'_>>, usize)> {
    let bytes = size_of_val(words);
    if bytes < size_of::<FILE_FULL_DIR_INFO>() {
        return Err(invalid_record());
    }
    // SAFETY: the slice starts on an eight-byte boundary, holds a complete
    // fixed header, and is initialized. Its fields accept every bit pattern.
    let header = unsafe { &*words.as_ptr().cast::<FILE_FULL_DIR_INFO>() };
    let next = header.NextEntryOffset as usize;
    let limit = if next == 0 {
        bytes
    } else {
        if !next.is_multiple_of(8) || next > bytes - size_of::<FILE_FULL_DIR_INFO>() {
            return Err(invalid_record());
        }
        next
    };
    let name_offset = offset_of!(FILE_FULL_DIR_INFO, FileName);
    let name_bytes = header.FileNameLength as usize;
    if name_bytes == 0
        || !name_bytes.is_multiple_of(2)
        || name_offset
            .checked_add(name_bytes)
            .is_none_or(|end| end > limit)
    {
        return Err(invalid_record());
    }
    // SAFETY: FileName is u16-aligned, and its entire byte range was checked
    // against this record. Derive the pointer from the full allocation.
    let name = unsafe {
        slice::from_raw_parts(
            words.as_ptr().cast::<u8>().add(name_offset).cast::<u16>(),
            name_bytes / 2,
        )
    };
    // Skip `.` and `..` directly on UTF-16 code units before allocating an `OsString`.
    if matches!(name, [0x002E] | [0x002E, 0x002E]) {
        return Ok((None, next / 8));
    }
    Ok((
        Some(RawRecordView {
            name_wide: name,
            attributes: header.FileAttributes,
            reparse_tag: if header.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                header.EaSize
            } else {
                0
            },
            size: u64::try_from(header.EndOfFile).map_err(|_| invalid_record())?,
            last_write: header.LastWriteTime,
        }),
        next / 8,
    ))
}

/// Returns an entry (or `None` for `.` / `..`) and the distance in words to
/// its successor (zero at batch end).
fn parse_record(words: &[u64]) -> io::Result<(Option<RawDirEntry>, usize)> {
    let (view, next) = parse_record_raw(words)?;
    Ok((view.map(|v| v.to_raw_entry()), next))
}

/// Convert a UTF-16 Windows filename directly into `Arc<OsStr>`, using a
/// stack-allocated ASCII fast path so the common case allocates exactly once
/// (for the `Arc<OsStr>` itself) instead of allocating an intermediate
/// `Vec<u8>` / `OsString`.
#[inline]
fn wide_to_arc_os_str(wide: &[u16]) -> Arc<OsStr> {
    if wide.len() <= 256 && wide.iter().all(|&unit| unit < 0x80) {
        let mut stack = [0u8; 256];
        for (dst, &unit) in stack.iter_mut().zip(wide.iter()) {
            *dst = unit as u8;
        }
        // SAFETY: Every code unit was verified `< 0x80` above, so the slice is
        // valid ASCII (and therefore valid UTF-8).
        let ascii = unsafe { std::str::from_utf8_unchecked(&stack[..wide.len()]) };
        Arc::from(OsStr::new(ascii))
    } else if wide.iter().all(|&unit| unit < 0x80) {
        let mut bytes = Vec::with_capacity(wide.len());
        bytes.extend(wide.iter().map(|&unit| unit as u8));
        // SAFETY: Every code unit was verified `< 0x80` above.
        let ascii = unsafe { String::from_utf8_unchecked(bytes) };
        Arc::from(OsStr::new(&ascii))
    } else {
        Arc::from(OsString::from_wide(wide))
    }
}

impl Iterator for BulkDirReader {
    type Item = io::Result<RawDirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let terminal = loop {
            match std::mem::replace(&mut self.position, Position::End) {
                Position::End => break None,
                Position::Query => match self.query() {
                    Ok(position) => self.position = position,
                    Err(error) => break Some(Err(error)),
                },
                Position::Record(offset) => {
                    let (entry, next) = match parse_record(&self.buffer[offset..]) {
                        Ok(record) => record,
                        Err(error) => break Some(Err(error)),
                    };
                    self.position = if next == 0 {
                        Position::Query
                    } else {
                        Position::Record(offset + next)
                    };
                    if let Some(entry) = entry {
                        return Some(Ok(entry));
                    }
                }
            }
        };
        self.release_buffer();
        terminal
    }
}

impl Drop for BulkDirReader {
    fn drop(&mut self) {
        self.release_buffer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeSet, fs, os::windows::fs::MetadataExt};
    use tempfile::tempdir;

    #[test]
    fn first_query_refusal_only_accepts_unsupported_errors() {
        use windows::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION,
            ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
        };
        for code in [
            ERROR_INVALID_PARAMETER,
            ERROR_NOT_SUPPORTED,
            ERROR_INVALID_FUNCTION,
        ] {
            assert!(is_bulk_query_unsupported(&io::Error::from_raw_os_error(
                code.0 as i32
            )));
        }
        for code in [ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND] {
            assert!(!is_bulk_query_unsupported(&io::Error::from_raw_os_error(
                code.0 as i32
            )));
        }
        assert!(!is_bulk_query_unsupported(&io::Error::other("no OS code")));
    }

    #[test]
    fn empty_directory_has_no_entries() -> io::Result<()> {
        let dir = tempdir()?;
        let mut reader = BulkDirReader::open(dir.path())?;
        assert!(reader.next().is_none());
        assert_eq!(reader.buffer.capacity(), 0);
        let queries = reader.queries();
        assert!(reader.next().is_none());
        assert_eq!(reader.queries(), queries);
        Ok(())
    }

    #[test]
    fn bulk_and_small_buffers_return_every_file_once() -> io::Result<()> {
        let dir = tempdir()?;
        let mut expected = BTreeSet::new();
        for index in 0..5_000 {
            let name = OsString::from(format!("entry-{index}"));
            fs::File::create(dir.path().join(&name))?;
            expected.insert(name);
        }
        let readers = [
            BulkDirReader::open(dir.path())?,
            BulkDirReader::with_buffer_size(dir.path(), 4096)?,
        ];
        let mut counts = Vec::new();
        for mut reader in readers {
            let mut actual = BTreeSet::new();
            for entry in &mut reader {
                assert!(actual.insert(entry?.name.to_os_string()), "duplicate entry");
            }
            assert_eq!(actual, expected);
            counts.push(reader.queries());
        }
        assert!(counts[0] <= expected.len() / 256 + 1, "{counts:?}");
        assert!(counts[1] > counts[0]);
        Ok(())
    }

    #[test]
    fn names_and_metadata_match_the_filesystem() -> io::Result<()> {
        let dir = tempdir()?;
        let dirname = "長い名前".repeat(53);
        let filename = "Živjo-📂.txt";
        fs::create_dir(dir.path().join(&dirname))?;
        fs::write(dir.path().join(filename), b"known payload")?;
        let mut names = BTreeSet::from([OsString::from(dirname), OsString::from(filename)]);
        for entry in BulkDirReader::open(dir.path())? {
            let entry = entry?;
            assert!(names.remove(entry.name.as_ref()));
            let meta = fs::symlink_metadata(dir.path().join(&*entry.name))?;
            assert_eq!(entry.attributes, meta.file_attributes());
            assert_eq!(entry.size, meta.len());
            assert_eq!(entry.last_write, meta.last_write_time() as i64);
            assert_eq!(entry.reparse_tag, 0);
        }
        assert!(names.is_empty());
        Ok(())
    }

    #[test]
    fn rejects_truncated_overlapping_and_misaligned_records() {
        let header_size = size_of::<FILE_FULL_DIR_INFO>();
        assert!(parse_record(&[]).is_err());
        let name_len = offset_of!(FILE_FULL_DIR_INFO, FileNameLength);
        for (next, name_bytes) in [
            (0, 0),
            (0, 3),
            (0, u32::MAX - 1),
            (8, 2),
            (header_size as u32 + 1, 2),
            (header_size as u32, 16),
            (2 * header_size as u32, 2),
        ] {
            let mut bytes = vec![0; header_size * 2];
            bytes[..4].copy_from_slice(&next.to_ne_bytes());
            bytes[name_len..name_len + 4].copy_from_slice(&name_bytes.to_ne_bytes());
            let words: Vec<_> = bytes
                .as_chunks::<8>()
                .0
                .iter()
                .map(|chunk| u64::from_ne_bytes(*chunk))
                .collect();
            assert_eq!(
                parse_record(&words).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn non_win32_query_errors_keep_their_hresult() {
        use windows::{
            core::{Error, HRESULT},
            Win32::Foundation::ERROR_INVALID_PARAMETER,
        };
        for code in [ERROR_NO_MORE_FILES, ERROR_INVALID_PARAMETER] {
            let hresult = HRESULT((0x8004_0000 | code.0) as i32);
            let error = query_error(Error::from_hresult(hresult))
                .err()
                .expect("query failure");
            assert_eq!(error.raw_os_error(), Some(hresult.0));
            assert!(!is_bulk_query_unsupported(&error));
        }
    }

    #[test]
    fn regular_file_fails_at_open_like_read_dir() -> io::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("file");
        File::create(&path)?;
        let expected = fs::read_dir(&path).unwrap_err();
        let actual = BulkDirReader::open(&path)
            .err()
            .expect("regular file opened");
        assert_eq!(actual.kind(), expected.kind());
        Ok(())
    }

    #[test]
    fn directory_link_lists_target_and_file_link_has_name_surrogate_tag() -> io::Result<()> {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let dir = tempdir()?;
        let target = dir.path().join("target");
        let alias = dir.path().join("alias");
        fs::create_dir(&target)?;
        let file = dir.path().join("file");
        File::create(&file)?;
        let link = target.join("link");
        symlink_file(file, &link)?;
        symlink_dir(&target, &alias)?;
        let entries = BulkDirReader::open(&alias)?.collect::<io::Result<Vec<_>>>()?;
        assert_eq!(entries.len(), 1);
        assert_eq!(&*entries[0].name, link.file_name().unwrap());
        assert_ne!(entries[0].attributes & FILE_ATTRIBUTE_REPARSE_POINT.0, 0);
        assert_ne!(entries[0].reparse_tag & 0x2000_0000, 0);
        Ok(())
    }

    #[test]
    fn record_tag_depends_on_reparse_attribute_and_size_must_be_nonnegative() {
        let tag = 0xa000_000c_u32;
        for (attributes, size, expected) in [
            (FILE_ATTRIBUTE_REPARSE_POINT.0, 0_i64, Some(tag)),
            (0, 0, Some(0)),
            (0, -1, None),
        ] {
            let mut bytes = [0; size_of::<FILE_FULL_DIR_INFO>()];
            let attrs = offset_of!(FILE_FULL_DIR_INFO, FileAttributes);
            let ea = offset_of!(FILE_FULL_DIR_INFO, EaSize);
            let eof = offset_of!(FILE_FULL_DIR_INFO, EndOfFile);
            let len = offset_of!(FILE_FULL_DIR_INFO, FileNameLength);
            let name = offset_of!(FILE_FULL_DIR_INFO, FileName);
            bytes[attrs..attrs + 4].copy_from_slice(&attributes.to_ne_bytes());
            bytes[ea..ea + 4].copy_from_slice(&tag.to_ne_bytes());
            bytes[eof..eof + 8].copy_from_slice(&size.to_ne_bytes());
            bytes[len..len + 4].copy_from_slice(&2_u32.to_ne_bytes());
            bytes[name..name + 2].copy_from_slice(&u16::from(b'x').to_ne_bytes());
            let words: Vec<_> = bytes
                .as_chunks::<8>()
                .0
                .iter()
                .map(|chunk| u64::from_ne_bytes(*chunk))
                .collect();
            let result = parse_record(&words);
            match expected {
                Some(tag) => assert_eq!(result.unwrap().0.unwrap().reparse_tag, tag),
                None => assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData),
            }
        }
    }

    #[test]
    fn terminal_parse_error_releases_buffer() -> io::Result<()> {
        let dir = tempdir()?;
        let mut reader = BulkDirReader::open(dir.path())?;
        reader.position = Position::Record(0); // Zeroed header has no file name.
        assert_eq!(
            reader.next().unwrap().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(reader.buffer.capacity(), 0);
        assert!(reader.next().is_none());
        Ok(())
    }

    #[test]
    fn missing_path_fails_at_open() -> io::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("missing");
        let expected = fs::read_dir(&path).unwrap_err();
        assert_eq!(
            BulkDirReader::open(&path).err().unwrap().kind(),
            expected.kind()
        );
        Ok(())
    }

    #[test]
    fn wide_to_arc_os_str_matches_from_wide_for_ascii_unicode_and_unpaired_surrogate() {
        let cases: &[&[u16]] = &[
            &[],
            &[
                b'f' as u16,
                b'i' as u16,
                b'l' as u16,
                b'e' as u16,
                b'.' as u16,
                b't' as u16,
                b'x' as u16,
                b't' as u16,
            ],
            &[0x0041, 0x00E9, 0x4E2D, 0x6587],
            &[b'b' as u16, 0xD800, b'a' as u16],
        ];
        for wide in cases {
            assert_eq!(
                &*wide_to_arc_os_str(wide),
                OsString::from_wide(wide).as_os_str()
            );
        }
    }

    #[test]
    fn next_batch_into_maps_and_filters_entries_in_place() -> io::Result<()> {
        let dir = tempdir()?;
        for name in ["keep_a.txt", "skip_b.txt", "keep_c.txt"] {
            fs::write(dir.path().join(name), b"x")?;
        }
        let mut reader = BulkDirReader::open(dir.path())?;
        let mut kept = Vec::new();
        while reader.next_batch_into(&mut kept, |raw| {
            let s = raw.name.to_string_lossy().into_owned();
            s.starts_with("keep_").then_some(s)
        })? {}
        let kept_set: BTreeSet<_> = kept.into_iter().collect();
        assert_eq!(
            kept_set,
            BTreeSet::from(["keep_a.txt".to_owned(), "keep_c.txt".to_owned()])
        );
        Ok(())
    }
}
