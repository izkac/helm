//! Copy a file with gaps (a sparse file, such as a virtual disk or a database)
//! without writing the gaps. `CopyFileExW` on Windows 10 fills them with
//! zeros on the drive, which takes as long and as much space as real data.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::fs::{FileExt as _, MetadataExt as _};
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;

use windows::Win32::Foundation::{ERROR_MORE_DATA, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FileStandardInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SPARSE_FILE, FILE_STANDARD_INFO,
};
use windows::Win32::System::Ioctl::{
    FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES, FSCTL_SET_SPARSE,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::file_attrs::FileFacts;
use crate::locked_file::holds_more;
use crate::native_copy::NativeCopyOutcome;
use crate::online_only::attributes_say_online_only;

/// Bytes read and written at a time.
const CHUNK: usize = 1024 * 1024;

/// Ranges asked for at a time.
const RANGES: usize = 1024;

/// Whether [`copy`] saves work for `file`: at least an eighth of it is gaps,
/// and a copy of its bytes, time and flags loses nothing. A file written a
/// moment ago can count as emptier than it is; [`copy`] still copies all of it.
///
/// `false` for links and files a cloud program keeps online: what is missing
/// there is not zeros.
pub fn worth_it(file: &File, metadata: &Metadata) -> bool {
    let attributes = metadata.file_attributes();
    let length = metadata.len();
    attributes & FILE_ATTRIBUTE_SPARSE_FILE.0 != 0
        && attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
        && !attributes_say_online_only(attributes)
        && allocated(file).is_ok_and(|used| used <= length - length / 8)
        && !holds_more(file, metadata)
}

/// Space the file takes on the drive.
fn allocated(file: &File) -> io::Result<u64> {
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: the handle is open, and the buffer matches `FileStandardInfo`.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileStandardInfo,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
    Ok(u64::try_from(info.AllocationSize).unwrap_or(u64::MAX))
}

/// Copy `source` to a new file at `destination` with the same gaps.
///
/// Like [`crate::native_copy::copy_file`]: `destination` must not exist,
/// `on_progress` receives the position reached (gaps count as copied) and
/// cancels with `false`, and nothing is left at `destination` unless the copy
/// is complete. `None` when the gaps cannot be kept, or the source changed its
/// size meanwhile; the ordinary copy can then be tried.
pub fn copy(
    source: &File,
    metadata: &Metadata,
    destination: &Path,
    on_progress: &mut dyn FnMut(u64) -> bool,
) -> io::Result<Option<NativeCopyOutcome>> {
    let copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let result = fill(source, metadata, &copy, on_progress);
    drop(copy);
    if !matches!(result, Ok(Some(NativeCopyOutcome::Completed { .. }))) {
        let _ = crate::fs_no_follow::remove_file_fast(destination);
    }
    result
}

fn fill(
    source: &File,
    metadata: &Metadata,
    copy: &File,
    on_progress: &mut dyn FnMut(u64) -> bool,
) -> io::Result<Option<NativeCopyOutcome>> {
    let length = metadata.len();
    if control(copy, FSCTL_SET_SPARSE, None, &mut []).is_err() {
        return Ok(None);
    }
    copy.set_len(length)?;

    let mut buffer = vec![0u8; CHUNK];
    let mut ranges = vec![FILE_ALLOCATED_RANGE_BUFFER::default(); RANGES];
    let mut asked = 0u64;
    while asked < length {
        let Ok((count, more)) = allocated_ranges(source, asked, length, &mut ranges) else {
            return Ok(None);
        };
        let listed = asked;
        for range in &ranges[..count] {
            let (Ok(start), Ok(size)) =
                (u64::try_from(range.FileOffset), u64::try_from(range.Length))
            else {
                return Ok(None);
            };
            // Ranges are whole blocks; the last one can pass the end.
            let end = start.saturating_add(size).min(length);
            let mut at = start.max(asked);
            while at < end {
                let want = usize::try_from(end - at).unwrap_or(CHUNK).min(CHUNK);
                let read = match source.seek_read(&mut buffer[..want], at) {
                    Ok(0) => return Ok(None),
                    Ok(read) => read,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                };
                write_all_at(copy, &buffer[..read], at)?;
                at += read as u64;
                if !on_progress(at) {
                    return Ok(Some(NativeCopyOutcome::Cancelled));
                }
            }
            asked = asked.max(end);
        }
        if !more {
            break;
        }
        if asked == listed {
            return Ok(None);
        }
    }
    if source.metadata()?.len() != length {
        return Ok(None);
    }
    if asked < length && !on_progress(length) {
        return Ok(Some(NativeCopyOutcome::Cancelled));
    }
    // As with `CopyFileExW`, a drive that refuses them does not fail the copy.
    let _ = FileFacts::of(metadata).apply(copy);
    Ok(Some(NativeCopyOutcome::Completed { bytes: length }))
}

fn write_all_at(file: &File, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        match file.seek_write(bytes, at) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                bytes = &bytes[written..];
                at += written as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The parts of `file` from `start` to `end` that hold data, in order: how many
/// were put into `ranges`, and whether there are more. NTFS also lists data
/// that was written but is not on the drive yet.
fn allocated_ranges(
    file: &File,
    start: u64,
    end: u64,
    ranges: &mut [FILE_ALLOCATED_RANGE_BUFFER],
) -> io::Result<(usize, bool)> {
    let too_large = |_| io::Error::from(io::ErrorKind::InvalidInput);
    let asked = FILE_ALLOCATED_RANGE_BUFFER {
        FileOffset: i64::try_from(start).map_err(too_large)?,
        Length: i64::try_from(end - start).map_err(too_large)?,
    };
    control(file, FSCTL_QUERY_ALLOCATED_RANGES, Some(&asked), ranges)
}

/// One control call on an open file: how many items it put into `output`, and
/// whether there was no room for more.
fn control(
    file: &File,
    code: u32,
    input: Option<&FILE_ALLOCATED_RANGE_BUFFER>,
    output: &mut [FILE_ALLOCATED_RANGE_BUFFER],
) -> io::Result<(usize, bool)> {
    const ITEM: usize = std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>();
    let mut returned = 0u32;
    // SAFETY: the handle is open, and both buffers live for this synchronous
    // call and are passed with their own sizes.
    let answered = unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            code,
            input.map(|input| std::ptr::from_ref(input).cast()),
            if input.is_some() { ITEM as u32 } else { 0 },
            (!output.is_empty()).then(|| output.as_mut_ptr().cast()),
            std::mem::size_of_val(output) as u32,
            Some(&mut returned),
            None,
        )
    };
    let more = match answered {
        Ok(()) => false,
        Err(error) if error.code() == ERROR_MORE_DATA.to_hresult() => true,
        Err(error) => return Err(io::Error::from_raw_os_error(error.code().0 & 0xffff)),
    };
    Ok((returned as usize / ITEM, more))
}

/// Make `file` one that can have gaps. For tests that need such a source.
#[doc(hidden)]
pub fn allow_gaps(file: &File) -> io::Result<()> {
    control(file, FSCTL_SET_SPARSE, None, &mut []).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    /// A file of `length` bytes that holds only `parts`, or `None` where the
    /// temporary folder's drive keeps no gaps.
    fn gapped(path: &Path, length: u64, parts: &[(u64, &[u8])]) -> Option<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap();
        if allow_gaps(&file).is_err() {
            eprintln!("this drive keeps no gaps");
            return None;
        }
        file.set_len(length).unwrap();
        for (at, bytes) in parts {
            write_all_at(&file, bytes, *at).unwrap();
        }
        Some(file)
    }

    fn copied(source: &File, to: &Path) -> Option<NativeCopyOutcome> {
        copy(source, &source.metadata().unwrap(), to, &mut |_| true).unwrap()
    }

    #[test]
    fn a_copy_has_the_same_bytes_and_the_same_gaps() {
        let dir = tempfile::tempdir().unwrap();
        // Data at the start, across a chunk border and in the last, half block;
        // then a file that ends in a gap, and one that is nothing but a gap.
        let long = vec![7u8; CHUNK + 5000];
        let end = 40 * MIB + 123;
        let cases: [&[(u64, &[u8])]; 3] = [
            &[(0, b"start"), (9 * MIB + 11, &long), (end - 3, b"end")],
            &[(3 * MIB, b"middle")],
            &[],
        ];
        for (number, parts) in cases.into_iter().enumerate() {
            let [from, to] = ["from", "to"].map(|name| dir.path().join(format!("{name}{number}")));
            // Still open for writing: what was just written must be in the copy.
            let Some(source) = gapped(&from, end, parts) else {
                return;
            };
            let metadata = source.metadata().unwrap();
            assert!(worth_it(&source, &metadata));

            let mut reached = 0;
            let outcome = copy(&source, &metadata, &to, &mut |at| {
                assert!(at > reached, "progress only moves on");
                reached = at;
                true
            });

            assert_eq!(
                outcome.unwrap(),
                Some(NativeCopyOutcome::Completed { bytes: end })
            );
            assert_eq!(reached, end);
            assert!(std::fs::read(&from).unwrap() == std::fs::read(&to).unwrap());
            let copy = File::open(&to).unwrap();
            assert!(
                allocated(&copy).unwrap() <= allocated(&source).unwrap(),
                "the gaps are still gaps"
            );
        }
    }

    /// More separate parts than one question to Windows returns.
    #[test]
    fn a_file_with_very_many_gaps_is_copied_whole() {
        let dir = tempfile::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| dir.path().join(name));
        let parts = 2 * RANGES as u64 + 7;
        let Some(source) = gapped(&from, parts * MIB / 4, &[]) else {
            return;
        };
        for part in 0..parts {
            write_all_at(&source, &(part + 1).to_le_bytes(), part * MIB / 4).unwrap();
        }
        assert!(copied(&source, &to).is_some());
        let copy = File::open(&to).unwrap();
        for part in 0..parts {
            let mut found = [0u8; 8];
            copy.seek_read(&mut found, part * MIB / 4).unwrap();
            assert_eq!(u64::from_le_bytes(found), part + 1);
        }
    }

    #[test]
    fn a_cancelled_copy_leaves_nothing_and_an_occupant_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| dir.path().join(name));
        let Some(source) = gapped(&from, 8 * MIB, &[(MIB, b"data")]) else {
            return;
        };
        let metadata = source.metadata().unwrap();
        let outcome = copy(&source, &metadata, &to, &mut |_| false).unwrap();
        assert_eq!(outcome, Some(NativeCopyOutcome::Cancelled));
        assert!(!to.exists());

        std::fs::write(&to, b"occupant").unwrap();
        let refused = copy(&source, &metadata, &to, &mut |_| true).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&to).unwrap(), b"occupant");
    }

    #[test]
    fn a_source_that_changed_its_size_is_left_to_the_ordinary_copy() {
        let dir = tempfile::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| dir.path().join(name));
        let Some(source) = gapped(&from, 8 * MIB, &[(MIB, b"data")]) else {
            return;
        };
        let metadata = source.metadata().unwrap();
        for changed in [9 * MIB, MIB] {
            source.set_len(changed).unwrap();
            assert_eq!(
                copy(&source, &metadata, &to, &mut |_| true).unwrap(),
                None,
                "{changed}"
            );
            assert!(!to.exists());
        }
    }

    #[test]
    fn full_files_and_files_with_more_than_bytes_are_left_to_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, vec![1u8; 300_000]).unwrap();
        let worth = || {
            let file = File::open(&path).unwrap();
            worth_it(&file, &file.metadata().unwrap())
        };
        assert!(!worth(), "no gaps");
        std::fs::remove_file(&path).unwrap();
        let Some(source) = gapped(&path, MIB, &[(0, &[1u8; CHUNK])]) else {
            return;
        };
        // Windows counts the space a file takes once its data is on the drive.
        source.sync_all().unwrap();
        assert!(!worth(), "it may have gaps, but is full");
        source.set_len(4 * MIB).unwrap();
        assert!(worth());
        std::fs::write(dir.path().join("file:mark"), b"stream").unwrap();
        assert!(!worth(), "a named stream");
    }
}
