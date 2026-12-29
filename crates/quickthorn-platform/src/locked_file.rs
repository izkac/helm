//! Windows files that stay locked to one handle until they are complete, or
//! until they are gone.
//!
//! **Create.** [`Folder::create_unfinished`] makes a brand-new file under its final
//! name that no other program can open and that Windows deletes by itself when
//! its handle closes, however that happens: an error, a cancel, a killed
//! process. [`finish`] turns it into an ordinary file. Nobody can see half a
//! file, and the hidden sibling plus rename that otherwise gives this is saved.
//!
//! Only a power cut or a system crash gets past the self-deletion. The file
//! then still carries [`UNFINISHED`], so recovery can tell it from a finished
//! one ([`discard_unfinished`]).
//!
//! **Delete.** [`open_for_delete`] opens a file so that nobody else can write,
//! rename or delete it; [`delete_open`] removes exactly that file. Whatever was
//! read through the handle is therefore still true when the file goes.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FileBasicInfo, FileDispositionInfo, FileDispositionInfoEx, FileStreamInfo,
    GetFileInformationByHandleEx, SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_ARCHIVE,
    FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE, FILE_ATTRIBUTE_SYSTEM,
    FILE_ATTRIBUTE_TEMPORARY, FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_ON_CLOSE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO,
    FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_INFO_BY_HANDLE_CLASS,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_STREAM_INFO, FILE_TRAVERSE, SYNCHRONIZE,
};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FileEaInformation, NtCreateFile, NtQueryInformationFile, FILE_CREATE, FILE_DELETE_ON_CLOSE,
    FILE_DIRECTORY_FILE, FILE_EA_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_REPARSE_POINT, FILE_SEQUENTIAL_ONLY, FILE_SYNCHRONOUS_IO_NONALERT,
};
use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, OBJ_CASE_INSENSITIVE, UNICODE_STRING};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use crate::file_attrs::FileFacts;

/// The attributes of a file that is still being written. No program leaves
/// this combination on a finished file, and [`finish`] clears it in the same
/// call that sets the file's own time and flags.
const UNFINISHED: u32 =
    FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_TEMPORARY.0;

fn set<T>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS, info: &T) -> io::Result<()> {
    // SAFETY: the handle is open, and every caller pairs `class` with its type.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            class,
            std::ptr::from_ref(info).cast(),
            std::mem::size_of::<T>() as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
}

fn set_delete_on_close(file: &File, delete: bool) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: delete };
    set(file, FileDispositionInfo, &info)
}

/// Whether files on this drive can be made to delete themselves in the call that
/// creates them, and told to stay later. Local NTFS can; elsewhere marking them
/// takes a call of its own. Asked once per drive letter: another file system
/// mounted in a folder below it only costs time, as [`finish`] then fails and
/// the copy is made the ordinary way.
fn made_self_deleting(folder: &File, path: &Path) -> bool {
    use std::sync::atomic::{AtomicU8, Ordering};
    // 0 not asked yet, 1 yes, 2 no.
    static DRIVES: [AtomicU8; 26] = [const { AtomicU8::new(0) }; 26];

    let Some(slot) = crate::native_copy::drive_letter(path)
        .and_then(|letter| letter.checked_sub(b'A'))
        .and_then(|index| DRIVES.get(usize::from(index)))
    else {
        return false;
    };
    match slot.load(Ordering::Relaxed) {
        0 => {
            let can = crate::native_copy::is_local_drive_path(path)
                && crate::fs_no_follow::volume_file_system(folder).is_ok_and(|name| name == "NTFS");
            slot.store(if can { 1 } else { 2 }, Ordering::Relaxed);
            can
        }
        known => known == 1,
    }
}

/// A new file nobody else can open, which is gone once closed unless
/// [`finish`] succeeds first.
#[derive(Debug)]
pub struct Unfinished {
    file: File,
    /// It was created to delete itself, rather than marked afterwards. Only
    /// the matching call makes it stay.
    made_self_deleting: bool,
}

impl std::ops::Deref for Unfinished {
    type Target = File;
    fn deref(&self) -> &File {
        &self.file
    }
}

impl std::ops::DerefMut for Unfinished {
    fn deref_mut(&mut self) -> &mut File {
        &mut self.file
    }
}

/// A folder held open while many of its files are read or made. Windows then
/// looks up one name per file instead of the whole path. Until it is dropped
/// nobody can rename, replace or delete the folder, so `path` stays its path.
pub struct Folder {
    handle: File,
    path: PathBuf,
    made_self_deleting: bool,
}

impl Folder {
    pub fn open(path: &Path) -> io::Result<Self> {
        let handle = OpenOptions::new()
            .access_mode(FILE_TRAVERSE.0 | FILE_READ_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)?;
        Ok(Self {
            made_self_deleting: made_self_deleting(&handle, path),
            handle,
            path: path.to_owned(),
        })
    }

    /// Open the file `name` for reading from start to end.
    pub fn read(&self, name: &OsStr) -> io::Result<File> {
        self.child(
            name,
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
            0,
            FILE_OPEN,
            FILE_SEQUENTIAL_ONLY | FILE_NON_DIRECTORY_FILE,
        )
    }

    /// [`open_for_delete`] for the file or folder `name`.
    pub fn open_for_delete(&self, name: &OsStr) -> io::Result<File> {
        self.child(
            name,
            FILE_GENERIC_READ.0 | DELETE.0,
            FILE_SHARE_READ,
            0,
            0,
            FILE_OPEN,
            FILE_OPEN_REPARSE_POINT,
        )
    }

    /// The open folder itself, to check once where it is.
    pub fn handle(&self) -> &File {
        &self.handle
    }

    /// Create the file `name`, which must not exist, locked and set to delete
    /// itself. With its final `size` known from the start, NTFS reserves the
    /// space together with the name, which saves a quarter of the time.
    pub fn create_unfinished(&self, name: &OsStr, size: u64) -> io::Result<Unfinished> {
        let made_self_deleting = self.made_self_deleting;
        let file = self.child(
            name,
            FILE_GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0,
            FILE_SHARE_MODE(0),
            size,
            UNFINISHED,
            FILE_CREATE,
            // FILE_CREATE alone can follow a dangling link and create
            // its target. The link itself must count as an occupant.
            FILE_NON_DIRECTORY_FILE
                | FILE_OPEN_REPARSE_POINT
                | if made_self_deleting {
                    FILE_DELETE_ON_CLOSE
                } else {
                    0
                },
        )?;
        if !made_self_deleting {
            if let Err(error) = set_delete_on_close(&file, true) {
                drop(file);
                let _ = std::fs::remove_file(self.path.join(name));
                return Err(error);
            }
        }
        Ok(Unfinished {
            file,
            made_self_deleting,
        })
    }

    /// Create the folder `name`, which must not exist, and keep it open.
    pub fn create_folder(&self, name: &OsStr) -> io::Result<File> {
        self.child(
            name,
            FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            0,
            0,
            FILE_CREATE,
            FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn child(
        &self,
        name: &OsStr,
        access: u32,
        share: FILE_SHARE_MODE,
        size: u64,
        attributes: u32,
        disposition: u32,
        options: u32,
    ) -> io::Result<File> {
        let mut wide: Vec<u16> = name.encode_wide().collect();
        // A path would leave the folder; such a name never comes from one.
        if wide.is_empty() || wide.iter().any(|&c| c == 0 || c == 0x2F || c == 0x5C) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let bytes = u16::try_from(wide.len() * 2)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: wide.as_mut_ptr(),
        };
        let object = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.handle.as_raw_handle(),
            ObjectName: &name,
            Attributes: OBJ_CASE_INSENSITIVE,
            ..Default::default()
        };
        let size = i64::try_from(size).unwrap_or(0);
        let mut handle = std::ptr::null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: every pointer is to a live local for this synchronous call.
        let code = unsafe {
            NtCreateFile(
                &mut handle,
                access,
                &object,
                &mut status,
                if size > 0 { &size } else { std::ptr::null() },
                attributes,
                share.0,
                disposition,
                options | FILE_SYNCHRONOUS_IO_NONALERT,
                std::ptr::null(),
                0,
            )
        };
        if code < 0 {
            // SAFETY: turns a status value into an error number.
            let error = unsafe { RtlNtStatusToDosError(code) };
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        // SAFETY: the call returned a new handle that nothing else owns.
        Ok(unsafe { File::from_raw_handle(handle) })
    }
}

/// Give a file from [`Folder::create_unfinished`] its time and flags and keep it. On an
/// error it still deletes itself when the handle closes.
pub fn finish(file: &Unfinished, facts: FileFacts) -> io::Result<()> {
    let modified = facts.modified.ok_or(io::ErrorKind::Unsupported)?;
    finish_with_attributes(file, modified, facts.flags)
}

/// Publish newly generated bytes without inheriting a source file's attributes.
/// Set the time explicitly so the undo proof remains valid across close.
pub fn finish_new(file: &Unfinished) -> io::Result<()> {
    finish_with_attributes(file, std::time::SystemTime::now(), 0)
}

fn finish_with_attributes(
    file: &Unfinished,
    modified: std::time::SystemTime,
    flags: u32,
) -> io::Result<()> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the handle is open and `info` matches `FileBasicInfo`.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileBasicInfo,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
    // What the folder passed on (such as "do not index") stays; zero times
    // mean "leave unchanged".
    let info = FILE_BASIC_INFO {
        LastWriteTime: file_time(modified)?,
        FileAttributes: (info.FileAttributes & !UNFINISHED) | flags | FILE_ATTRIBUTE_ARCHIVE.0,
        ..Default::default()
    };
    set(file, FileBasicInfo, &info)?;
    keep(file)
}

/// Take the self-deletion back, the way it was asked for.
fn keep(file: &Unfinished) -> io::Result<()> {
    if file.made_self_deleting {
        // Without the delete flag this takes "delete on close" back.
        let stay = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_ON_CLOSE,
        };
        set(file, FileDispositionInfoEx, &stay)
    } else {
        set_delete_on_close(file, false)
    }
}

/// 100 ns ticks since 1601, as NTFS stores them.
fn file_time(time: std::time::SystemTime) -> io::Result<i64> {
    const UNIX_EPOCH_TICKS: i128 = 116_444_736_000_000_000;
    let ticks = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => UNIX_EPOCH_TICKS + (since.as_nanos() / 100) as i128,
        Err(before) => UNIX_EPOCH_TICKS - (before.duration().as_nanos() / 100) as i128,
    };
    // Zero and below have special meanings to Windows.
    i64::try_from(ticks)
        .ok()
        .filter(|&ticks| ticks > 0)
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Remove `path` if it is a file [`Folder::create_unfinished`] made and a power cut
/// kept. Returns whether it was. Only for a path whose write is on record as
/// started and not finished.
pub fn discard_unfinished(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(found)
            if found.file_type().is_file()
                && found.file_attributes() & UNFINISHED == UNFINISHED => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// What copying a small file needs to know about it, asked in one call.
pub struct Source {
    pub len: u64,
    pub is_dir: bool,
    pub facts: FileFacts,
    /// It has something besides its bytes, as [`holds_more`] tells.
    pub holds_more: bool,
    /// As [`is_plain`] tells.
    pub is_plain: bool,
}

impl Source {
    pub fn of(file: &File) -> io::Result<Self> {
        let all = crate::fs_no_follow::query_all(file)?;
        let attributes = all.BasicInformation.FileAttributes;
        let holds_more = attributes & FILE_ATTRIBUTE_ENCRYPTED.0 != 0
            || all.EaInformation.EaSize != 0
            || has_streams(file);
        Ok(Self {
            len: u64::try_from(all.StandardInformation.EndOfFile).unwrap_or(0),
            is_dir: all.StandardInformation.Directory,
            facts: FileFacts::of_windows(all.BasicInformation.LastWriteTime, attributes),
            holds_more,
            is_plain: attributes & SPECIAL == 0 && !holds_more,
        })
    }
}

const SPECIAL: u32 =
    FILE_ATTRIBUTE_COMPRESSED.0 | FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_SPARSE_FILE.0;

/// Whether writing the bytes of `file` anew gives the same file: it
/// [`holds_more`] than them in no way, and has no compression or gaps.
pub fn is_plain(file: &File, metadata: &std::fs::Metadata) -> bool {
    metadata.file_attributes() & SPECIAL == 0 && !holds_more(file, metadata)
}

/// Whether a copy of only the bytes, time and flags of `file` would lose
/// something: a named stream (the mark of a downloaded file is one), extended
/// attributes (Linux on Windows keeps permissions there), or encryption.
/// `true` when that cannot be told.
pub fn holds_more(file: &File, metadata: &std::fs::Metadata) -> bool {
    if metadata.file_attributes() & FILE_ATTRIBUTE_ENCRYPTED.0 != 0 || has_streams(file) {
        return true;
    }
    let mut status = IO_STATUS_BLOCK::default();
    let mut extended = FILE_EA_INFORMATION { EaSize: 1 };
    // SAFETY: the handle is open, and the buffer matches `FileEaInformation`.
    let answered = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            std::ptr::from_mut(&mut extended).cast(),
            std::mem::size_of::<FILE_EA_INFORMATION>() as u32,
            FileEaInformation,
        )
    };
    answered != 0 || extended.EaSize != 0
}

/// Whether the file has a named stream besides its bytes, or that cannot be told.
fn has_streams(file: &File) -> bool {
    // Room for the one record of the unnamed stream; a second one adds more
    // than fits or is linked from the first.
    #[repr(C)]
    #[derive(Default)]
    struct OneStream {
        info: FILE_STREAM_INFO,
        name: [u16; 16],
    }
    let mut stream = OneStream::default();
    // SAFETY: the handle is open and the buffer has the size passed.
    let listed = unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileStreamInfo,
            std::ptr::from_mut(&mut stream).cast(),
            std::mem::size_of::<OneStream>() as u32,
        )
    };
    match listed {
        Ok(()) => stream.info.NextEntryOffset != 0,
        // FAT and exFAT keep no streams and refuse the question.
        Err(error) => ![1, 50, 87].contains(&(error.code().0 & 0xffff)),
    }
}

/// Open the file or folder at `path` for reading and deleting while nobody else
/// may write, rename or delete it. Fails while another program has it open for
/// any of those. Never follows a link.
pub fn open_for_delete(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .access_mode(FILE_GENERIC_READ.0 | DELETE.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
}

/// Open the file or folder at `path` for reading while nobody else may write
/// to it. Fails while another program has it open for writing. It can still be
/// renamed or deleted. Never follows a link.
pub fn open_unwritten(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
}

/// Delete the entry behind a handle from [`open_for_delete`]. A folder that
/// holds anything is refused.
pub fn delete_open(file: File) -> io::Result<()> {
    // The name goes at once, also while a reader still has the file open.
    // Drives that do not know this way take the plain one.
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0,
        ),
    };
    set(&file, FileDispositionInfoEx, &info).or_else(|_| set_delete_on_close(&file, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn create_unfinished(path: &Path) -> io::Result<Unfinished> {
        Folder::open(path.parent().unwrap())?.create_unfinished(path.file_name().unwrap(), 5)
    }

    fn facts(dir: &Path) -> FileFacts {
        let source = dir.join("source");
        std::fs::write(&source, b"x").unwrap();
        FileFacts::of(&std::fs::metadata(source).unwrap())
    }

    #[test]
    fn a_file_with_anything_besides_its_bytes_is_not_plain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.exe");
        std::fs::write(&path, b"bytes").unwrap();
        let plain = || {
            let file = File::open(&path).unwrap();
            is_plain(&file, &file.metadata().unwrap())
        };
        assert!(plain());
        let mark = dir.path().join("setup.exe:Zone.Identifier");
        std::fs::write(&mark, b"[ZoneTransfer]\r\nZoneId=3").unwrap();
        assert!(!plain(), "the mark of a downloaded file");
        std::fs::remove_file(&mark).unwrap();
        assert!(plain());
    }

    /// Drives that cannot make a self-deleting file in one call mark it after.
    #[test]
    fn a_file_marked_after_creation_behaves_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let mut folder = Folder::open(dir.path()).unwrap();
        for in_one_call in [folder.made_self_deleting, false] {
            folder.made_self_deleting = in_one_call;
            let [gone, kept] = ["gone", "kept"].map(|name| {
                let mut file = folder.create_unfinished(OsStr::new(name), 5).unwrap();
                file.write_all(b"whole").unwrap();
                file
            });
            finish(&kept, facts(dir.path())).unwrap();
            drop((gone, kept));
            assert!(!dir.path().join("gone").exists());
            assert_eq!(std::fs::read(dir.path().join("kept")).unwrap(), b"whole");
            std::fs::remove_file(dir.path().join("kept")).unwrap();
        }
    }

    #[test]
    fn exclusive_directory_creation_refuses_a_dangling_link() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("missing");
        let link = dir.path().join("link");
        if let Err(error) = std::os::windows::fs::symlink_dir(&missing, &link) {
            if error.raw_os_error() == Some(1314) || error.kind() == io::ErrorKind::PermissionDenied
            {
                eprintln!("no permission to create a symbolic link");
                return Ok(());
            }
            return Err(error);
        }
        let folder = Folder::open(dir.path())?;
        let created = folder.create_folder(OsStr::new("link"));
        assert!(
            created.is_err(),
            "a dangling directory link occupies the name"
        );
        assert_eq!(std::fs::read_link(&link)?, missing);
        assert!(!missing.try_exists()?);
        Ok(())
    }

    #[test]
    fn exclusive_file_creation_refuses_a_dangling_link() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("missing");
        let link = dir.path().join("link");
        if let Err(error) = std::os::windows::fs::symlink_file(&missing, &link) {
            // ERROR_PRIVILEGE_NOT_HELD on machines without developer mode.
            if error.raw_os_error() == Some(1314) || error.kind() == io::ErrorKind::PermissionDenied
            {
                eprintln!("no permission to create a symbolic link");
                return Ok(());
            }
            return Err(error);
        }
        let mut folder = Folder::open(dir.path())?;
        for in_one_call in [folder.made_self_deleting, false] {
            folder.made_self_deleting = in_one_call;
            let created = folder.create_unfinished(OsStr::new("link"), 8);
            assert!(created.is_err(), "a dangling link occupies the name");
            assert_eq!(std::fs::read_link(&link)?, missing);
            assert!(!missing.try_exists()?);
        }
        Ok(())
    }

    #[test]
    fn a_source_is_told_apart_in_one_answer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        std::fs::write(&path, b"bytes").unwrap();
        let old = std::time::UNIX_EPOCH - std::time::Duration::from_millis(1_234_567);
        for modified in [old, std::time::SystemTime::now()] {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            file.set_modified(modified).unwrap();
            let (seen, meta) = (Source::of(&file).unwrap(), file.metadata().unwrap());
            assert_eq!((seen.len, seen.is_dir), (5, false));
            assert_eq!(seen.facts.modified, meta.modified().ok());
            assert_eq!(seen.facts.flags, FileFacts::of(&meta).flags);
            assert!(seen.is_plain && !seen.holds_more);
        }
        std::fs::write(dir.path().join("source:mark"), b"x").unwrap();
        let seen = Source::of(&File::open(&path).unwrap()).unwrap();
        assert!(seen.holds_more && !seen.is_plain);
        let folder = Folder::open(dir.path()).unwrap();
        assert!(Source::of(folder.handle()).unwrap().is_dir);
        delete_open(folder.open_for_delete(OsStr::new("source")).unwrap()).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn an_unfinished_file_is_locked_and_removes_itself() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.txt");
        let mut file = create_unfinished(&path).unwrap();
        file.write_all(b"half").unwrap();
        assert!(File::open(&path).is_err(), "nobody may read half a file");
        assert!(
            discard_unfinished(&path).is_err(),
            "a live write is not swept"
        );
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn a_finished_file_is_ordinary() {
        let dir = tempfile::tempdir().unwrap();
        let facts = facts(dir.path());
        let path = dir.path().join("new.txt");
        let mut file = create_unfinished(&path).unwrap();
        file.write_all(b"whole").unwrap();
        finish(&file, facts).unwrap();
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"whole");
        let (copy, source) = (
            std::fs::metadata(&path).unwrap(),
            std::fs::metadata(dir.path().join("source")).unwrap(),
        );
        assert_eq!(copy.modified().unwrap(), source.modified().unwrap());
        assert_eq!(copy.file_attributes(), source.file_attributes());
        assert!(!discard_unfinished(&path).unwrap());
        assert!(path.exists());
    }

    #[test]
    fn a_read_only_source_makes_a_read_only_copy() {
        let dir = tempfile::tempdir().unwrap();
        let mut facts = facts(dir.path());
        facts.flags = 1;
        let path = dir.path().join("new.txt");
        finish(&create_unfinished(&path).unwrap(), facts).unwrap();
        assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
        crate::file_attrs::set_windows_attrs(
            &path,
            crate::file_attrs::WindowsAttrsPatch {
                read_only: Some(false),
                hidden: None,
                archive: None,
            },
        )
        .unwrap();
    }

    #[test]
    fn a_folder_reads_and_makes_only_its_own_files() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(dir.path().join("outside.txt"), b"outside").unwrap();
        let folder = Folder::open(&inner).unwrap();
        for name in ["..\\outside.txt", "../outside.txt", "sub\\x", "", "a\0b"] {
            assert!(folder.read(OsStr::new(name)).is_err(), "{name:?}");
            assert!(folder.create_unfinished(OsStr::new(name), 1).is_err());
        }
        let missing = folder.read(OsStr::new("missing.txt")).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        // A wrong size, as when the source shrinks, leaves nothing behind it.
        let mut file = folder
            .create_unfinished(OsStr::new("a.txt"), 1 << 20)
            .unwrap();
        file.write_all(b"short").unwrap();
        finish(&file, facts(dir.path())).unwrap();
        drop(file);
        let mut text = String::new();
        let mut back = folder.read(OsStr::new("A.TXT")).unwrap();
        std::io::Read::read_to_string(&mut back, &mut text).unwrap();
        assert_eq!(text, "short");
        // Files copied later must not end up in a folder that was moved away.
        drop(back);
        let elsewhere = dir.path().join("elsewhere");
        assert!(std::fs::rename(&inner, &elsewhere).is_err());
        drop(folder);
        std::fs::rename(&inner, &elsewhere).unwrap();
    }

    #[test]
    fn an_occupied_name_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mine.txt");
        std::fs::write(&path, b"mine").unwrap();
        let refused = create_unfinished(&path).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"mine");
    }

    /// What a power cut leaves: the marked file, without the self-deletion.
    #[test]
    fn a_marked_leftover_is_recognised_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cut.txt");
        let file = create_unfinished(&path).unwrap();
        keep(&file).unwrap();
        drop(file);
        assert!(path.exists());
        assert!(discard_unfinished(&path).unwrap());
        assert!(!path.exists());
        assert!(!discard_unfinished(&path).unwrap());
    }

    #[test]
    fn a_file_open_for_delete_cannot_change_underneath() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.txt");
        std::fs::write(&path, b"old").unwrap();
        let writer = OpenOptions::new().write(true).open(&path).unwrap();
        assert!(open_for_delete(&path).is_err(), "a writer is still at it");
        drop(writer);
        let file = open_for_delete(&path).unwrap();
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::rename(&path, dir.path().join("moved")).is_err());
        delete_open(file).unwrap();
        assert!(!path.exists());
    }
}
