//! Named streams: data a Windows drive keeps beside a file's own bytes, under
//! the same name. The best known one is the mark of a downloaded file, which
//! makes Windows ask before running it.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;

use windows_sys::Win32::Foundation::{
    ERROR_HANDLE_EOF, ERROR_INVALID_FUNCTION, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER,
    ERROR_MORE_DATA, ERROR_NOT_SUPPORTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileStreamInfo, GetFileInformationByHandleEx, FILE_STREAM_INFO,
};

/// Give the file at `copy` every named stream of `source`. A drive that keeps
/// no streams gets none, as with Windows' own copy.
///
/// Writing a stream moves the file's modified time, so set that afterwards.
pub fn copy_all(source: &File, copy: &Path) -> io::Result<()> {
    let names = match names(source) {
        Err(error) if keeps_no_streams(&error) => return Ok(()),
        listed => listed?,
    };
    if names.is_empty() {
        return Ok(());
    }
    let source = crate::rename_no_replace::final_windows_directory_path(source)?;
    for name in names {
        let stream = |path: &Path| {
            let mut path = path.as_os_str().to_owned();
            path.push(OsString::from_wide(&name));
            path
        };
        let mut from = File::open(stream(&source))?;
        let mut to = match File::create(stream(copy)) {
            Err(error) if keeps_no_streams(&error) => return Ok(()),
            created => created?,
        };
        io::copy(&mut from, &mut to)?;
    }
    Ok(())
}

fn keeps_no_streams(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(
            ERROR_INVALID_FUNCTION
                | ERROR_INVALID_NAME
                | ERROR_INVALID_PARAMETER
                | ERROR_NOT_SUPPORTED
        )
    )
}

/// Every stream except the unnamed one, as `:name:$DATA`.
pub(crate) fn names(file: &File) -> io::Result<Vec<Vec<u16>>> {
    let mut buffer = vec![0u64; 8 * 1024];
    loop {
        let bytes = buffer.len() * 8;
        // SAFETY: the buffer is aligned for FILE_STREAM_INFO and its size is exact.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStreamInfo,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
            )
        } != 0
        {
            break;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_HANDLE_EOF) => return Ok(Vec::new()),
            Some(ERROR_MORE_DATA) if bytes < 16 * 1024 * 1024 => {
                buffer = vec![0; buffer.len() * 2];
            }
            _ => return Err(error),
        }
    }
    let mut names = Vec::new();
    let mut offset = 0;
    loop {
        // SAFETY: the kernel wrote a chain of records inside the buffer. Each
        // offset is the previous record's own link, and the name is counted.
        let (next, name) = unsafe {
            let record = buffer
                .as_ptr()
                .cast::<u8>()
                .add(offset)
                .cast::<FILE_STREAM_INFO>();
            let name = std::slice::from_raw_parts(
                std::ptr::addr_of!((*record).StreamName).cast::<u16>(),
                (*record).StreamNameLength as usize / 2,
            );
            ((*record).NextEntryOffset as usize, name.to_vec())
        };
        if !name.starts_with(&[u16::from(b':'); 2]) {
            names.push(name);
        }
        if next == 0 {
            return Ok(names);
        }
        offset += next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_gets_every_named_stream() {
        let dir = tempfile::tempdir().unwrap();
        let (source, copy) = (dir.path().join("setup.exe"), dir.path().join("copy.exe"));
        std::fs::write(&source, b"bytes").unwrap();
        std::fs::write(&copy, b"bytes").unwrap();
        copy_all(&File::open(&source).unwrap(), &copy).unwrap();
        assert!(names(&File::open(&copy).unwrap()).unwrap().is_empty());

        let stream = |path: &Path, name: &str| format!("{}:{name}", path.display());
        std::fs::write(stream(&source, "Zone.Identifier"), b"[ZoneTransfer]").unwrap();
        for index in 0..60 {
            let name = format!("a rather long name for a stream {index}");
            std::fs::write(stream(&source, &name), vec![index; 1000]).unwrap();
        }
        copy_all(&File::open(&source).unwrap(), &copy).unwrap();
        let sorted = |path: &Path| {
            let mut names = names(&File::open(path).unwrap()).unwrap();
            names.sort();
            names
        };
        assert_eq!(sorted(&copy).len(), 61);
        assert_eq!(sorted(&copy), sorted(&source));
        for name in ["Zone.Identifier", "a rather long name for a stream 59"] {
            assert_eq!(
                std::fs::read(stream(&copy, name)).unwrap(),
                std::fs::read(stream(&source, name)).unwrap()
            );
        }
        assert_eq!(std::fs::read(&copy).unwrap(), b"bytes");
    }
}
