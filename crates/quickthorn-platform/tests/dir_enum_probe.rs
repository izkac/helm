//! Probe, not a gate: Windows directory enumeration strategies on a large
//! directory — std `read_dir` (FindFirstFileW, one entry per call) versus
//! FindFirstFileExW with basic info + large fetch, versus
//! GetFileInformationByHandleEx(FileFullDirectoryInfo) into a 64 KiB buffer.
//!
//! `QUICKTHORN_ENUM_PROBE_DIR=S:\Test cargo test -p quickthorn-platform --release --test dir_enum_probe -- --ignored --nocapture`

#![cfg(windows)]
#![allow(clippy::expect_used, clippy::unwrap_used, unsafe_code)]

use std::os::windows::ffi::OsStrExt;
use std::time::Instant;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FileFullDirectoryInfo, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
    FindNextFileW, GetFileInformationByHandleEx, FILE_FLAG_BACKUP_SEMANTICS, FILE_FULL_DIR_INFO,
    FILE_LIST_DIRECTORY, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn find_ex(dir: &std::path::Path) -> usize {
    let pattern = wide(dir.join("*").as_os_str());
    let mut data = WIN32_FIND_DATAW::default();
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            (&raw mut data).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }
    .expect("FindFirstFileExW");
    let mut count = 1;
    while unsafe { FindNextFileW(handle, &raw mut data) }.is_ok() {
        count += 1;
    }
    unsafe { FindClose(handle) }.expect("FindClose");
    count
}

fn by_handle(dir: &std::path::Path) -> usize {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(dir)
        .expect("open directory");
    let handle = HANDLE(file.as_raw_handle());
    let mut buffer = vec![0u64; 64 * 1024 / 8];
    let mut count = 0;
    while unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileFullDirectoryInfo,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
        )
    }
    .is_ok()
    {
        let mut offset = 0usize;
        loop {
            let info = unsafe {
                &*(buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(offset)
                    .cast::<FILE_FULL_DIR_INFO>())
            };
            count += 1;
            if info.NextEntryOffset == 0 {
                break;
            }
            offset += info.NextEntryOffset as usize;
        }
    }
    drop(file);
    count
}

#[test]
#[ignore = "timing probe against a real directory"]
fn windows_enumeration_strategies() {
    let Some(dir) = std::env::var_os("QUICKTHORN_ENUM_PROBE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    for _ in 0..3 {
        let t = Instant::now();
        let n = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.metadata().is_ok())
            .count();
        let std_time = t.elapsed();
        let t = Instant::now();
        let m = find_ex(&dir);
        let ex_time = t.elapsed();
        let t = Instant::now();
        let k = by_handle(&dir);
        let handle_time = t.elapsed();
        println!("std {n} {std_time:?} | FindFirstFileEx large {m} {ex_time:?} | by-handle 64K {k} {handle_time:?}");
    }
}
