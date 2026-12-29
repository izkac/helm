//! Files that a cloud program (OneDrive, iCloud Drive, Dropbox) keeps online
//! only: they are listed with their size, and reading them downloads them.

use std::path::Path;

/// Whether these Windows file attributes mark such a file: offline, recall on
/// open, or recall on data access. Folders are never one.
#[cfg(any(windows, test))]
pub(crate) const fn attributes_say_online_only(attributes: u32) -> bool {
    const DIRECTORY: u32 = 0x10;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    attributes & DIRECTORY == 0
        && attributes & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

/// Whether reading the file at `path` would first download it. A link answers
/// for the file it leads to. `false` when that cannot be told, and always on
/// Linux, where nothing marks such files. Downloads nothing itself.
#[cfg(windows)]
pub fn is_online_only(path: &Path) -> bool {
    use std::os::windows::{ffi::OsStrExt as _, fs::MetadataExt as _};
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
        FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_FLAGS, WIN32_FIND_DATAW,
    };
    const NAME_SURROGATE: u32 = 0x2000_0000;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut found = WIN32_FIND_DATAW::default();
    // Asked of the folder: a file does not say "recall on open" itself, and
    // opening it to ask could already download it.
    // SAFETY: the path ends in NUL and `found` is the type `FindExInfoBasic` fills.
    let Ok(search) = (unsafe {
        FindFirstFileExW(
            PCWSTR(wide.as_ptr()),
            FindExInfoBasic,
            std::ptr::from_mut(&mut found).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_FLAGS(0),
        )
    }) else {
        return false;
    };
    // SAFETY: `search` was opened above and is closed once.
    let _ = unsafe { FindClose(search) };
    let is_link = found.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        && found.dwReserved0 & NAME_SURROGATE != 0;
    if is_link {
        return std::fs::metadata(path)
            .is_ok_and(|target| attributes_say_online_only(target.file_attributes()));
    }
    attributes_say_online_only(found.dwFileAttributes)
}

#[cfg(target_os = "macos")]
pub fn is_online_only(path: &Path) -> bool {
    use std::os::macos::fs::MetadataExt as _;
    const SF_DATALESS: u32 = 0x4000_0000;
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.st_flags() & SF_DATALESS != 0)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn is_online_only(_path: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_cloud_attribute_marks_a_file_but_no_folder() {
        for attribute in [0x1000, 0x4_0000, 0x40_0000] {
            assert!(attributes_say_online_only(attribute | 0x20));
            assert!(!attributes_say_online_only(attribute | 0x10));
        }
        // Archive, a link or cloud file that is here, always kept, on demand allowed.
        for attribute in [0, 0x20, 0x400, 0x8_0000, 0x10_0000] {
            assert!(!attributes_say_online_only(attribute));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_real_offline_file_is_found_also_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cloud.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(!is_online_only(&file));
        assert!(!is_online_only(&dir.path().join("missing")));
        let done = std::process::Command::new("attrib")
            .arg("+O")
            .arg(&file)
            .status()
            .unwrap();
        assert!(done.success());
        assert!(is_online_only(&file));
        assert!(!is_online_only(dir.path()));
        let link = dir.path().join("link.txt");
        // Making links needs a right that not every account has.
        if std::os::windows::fs::symlink_file(&file, &link).is_ok() {
            assert!(is_online_only(&link));
        }
    }
}
