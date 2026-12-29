//! Opt-in elevated Windows NTFS MFT/USN volume enumerator (ADR-0196).
//!
//! Disabled by default. Enable with `QUICKTHORN_NTFS_MFT_SCAN=1` when running
//! elevated on Windows NTFS volumes. Unprivileged or non-NTFS calls return
//! `Err(PermissionDenied | Unsupported)` immediately without prompting for
//! elevation so callers fall back transparently to the parallel directory
//! walker.

#[cfg(any(windows, test))]
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Environment toggle that enables opt-in elevated NTFS MFT/USN scanning.
pub const OPT_IN_ENV: &str = "QUICKTHORN_NTFS_MFT_SCAN";

/// Settings-driven opt-in (`performance.ntfs_mft_scan`, ADR-0197).
static SETTINGS_OPT_IN: AtomicBool = AtomicBool::new(false);

/// Update the in-process settings opt-in for elevated NTFS MFT volume scans.
pub fn set_settings_opt_in(enabled: bool) {
    SETTINGS_OPT_IN.store(enabled, Ordering::Relaxed);
}

/// One NTFS Master File Table entry yielded by `FSCTL_ENUM_USN_DATA`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NtfsMftEntry {
    /// 64-bit NTFS file reference number (48-bit MFT index + 16-bit sequence).
    pub file_ref: u64,
    /// Parent directory's 64-bit NTFS file reference number.
    pub parent_ref: u64,
    /// Native Windows file attribute flags (`FILE_ATTRIBUTE_*`).
    pub attributes: u32,
    /// Entry basename as stored in NTFS UTF-16.
    pub name: OsString,
}

impl NtfsMftEntry {
    /// Whether this MFT record represents a directory.
    pub const fn is_dir(&self) -> bool {
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }
}

/// Whether the user explicitly opted in via `performance.ntfs_mft_scan` or
/// [`OPT_IN_ENV`] (`1` / `true`).
pub fn is_opted_in() -> bool {
    if SETTINGS_OPT_IN.load(Ordering::Relaxed) {
        return true;
    }
    std::env::var(OPT_IN_ENV)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// Enumerate every entry on the local NTFS volume containing `path` using
/// `DeviceIoControl(FSCTL_ENUM_USN_DATA)`.
///
/// Fails closed with `PermissionDenied` when the process lacks volume-read
/// privileges and `Unsupported` when not opted in, on non-Windows platforms,
/// or on non-NTFS volumes.
pub fn enumerate_volume_if_opted_in(path: &Path) -> io::Result<Vec<NtfsMftEntry>> {
    if !is_opted_in() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("NTFS MFT scan is opt-in (set {OPT_IN_ENV}=1 when elevated)"),
        ));
    }
    enumerate_volume(path)
}

/// One matching entry resolved under a requested NTFS root directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NtfsSubtreeMatch {
    /// Path components relative to the requested root directory (`["sub", "file.txt"]`).
    pub relative_components: Vec<OsString>,
    /// Native Windows file attribute flags (`FILE_ATTRIBUTE_*`).
    pub attributes: u32,
}

/// Outcome of an opt-in NTFS MFT subtree search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NtfsSubtreeScan {
    /// Entries inside the requested root that passed the caller's predicate.
    pub matches: Vec<NtfsSubtreeMatch>,
    /// Number of MFT records inspected on the volume.
    pub scanned: u64,
    /// True if stopped early via the caller's cancel flag.
    pub cancelled: bool,
}

/// Search entries under `root` on a local NTFS volume using
/// `DeviceIoControl(FSCTL_ENUM_USN_DATA)` when explicitly opted in
/// (`performance.ntfs_mft_scan` or `QUICKTHORN_NTFS_MFT_SCAN=1`).
///
/// Only entries for which `predicate(name, is_dir, attributes)` returns `true`
/// have their relative paths resolved against `root`. Fails closed with
/// `Unsupported` when not opted in, on non-Windows platforms, or on non-NTFS
/// volumes, and `PermissionDenied` when unprivileged.
pub fn find_subtree_if_opted_in<F>(
    root: &Path,
    cancel: &AtomicBool,
    max_depth: Option<usize>,
    exclude_hidden: bool,
    predicate: F,
) -> io::Result<NtfsSubtreeScan>
where
    F: FnMut(&OsStr, bool, u32) -> bool,
{
    if !is_opted_in() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("NTFS MFT scan is opt-in (set {OPT_IN_ENV}=1 when elevated)"),
        ));
    }
    find_subtree(root, cancel, max_depth, exclude_hidden, predicate)
}

#[cfg(windows)]
fn find_subtree<F>(
    root: &Path,
    cancel: &AtomicBool,
    max_depth: Option<usize>,
    exclude_hidden: bool,
    mut predicate: F,
) -> io::Result<NtfsSubtreeScan>
where
    F: FnMut(&OsStr, bool, u32) -> bool,
{
    // Resolve the root directory's 64-bit NTFS file reference number first so
    // non-existent or non-directory roots fail cleanly before touching the volume.
    let root_meta = std::fs::metadata(root)?;
    if !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "NTFS MFT subtree search requires a directory root",
        ));
    }
    let root_id = crate::fs_no_follow::entry_identity(root)?;
    let root_ref = root_id[1];

    let mut dirs: HashMap<u64, (u64, OsString)> = HashMap::new();
    let mut candidates: Vec<NtfsMftEntry> = Vec::new();
    let mut scanned = 0u64;
    let mut cancelled = false;

    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    stream_volume_entries(root, cancel, |entry| {
        scanned += 1;
        let is_dir = entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let is_hidden = entry.attributes & FILE_ATTRIBUTE_HIDDEN != 0;
        if is_dir && (!exclude_hidden || !is_hidden || entry.file_ref == root_ref) {
            dirs.insert(entry.file_ref, (entry.parent_ref, entry.name.clone()));
        }
        if predicate(&entry.name, is_dir, entry.attributes) {
            candidates.push(entry);
        }
    })?;
    if cancel.load(Ordering::Relaxed) {
        cancelled = true;
    }
    if cancelled {
        return Ok(NtfsSubtreeScan {
            matches: Vec::new(),
            scanned,
            cancelled: true,
        });
    }

    let matches = resolve_subtree_matches(root_ref, &dirs, &candidates, max_depth);
    Ok(NtfsSubtreeScan {
        matches,
        scanned,
        cancelled: false,
    })
}

#[cfg(not(windows))]
fn find_subtree<F>(
    _root: &Path,
    _cancel: &AtomicBool,
    _max_depth: Option<usize>,
    _exclude_hidden: bool,
    _predicate: F,
) -> io::Result<NtfsSubtreeScan>
where
    F: FnMut(&OsStr, bool, u32) -> bool,
{
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "NTFS MFT scan is only supported on Windows",
    ))
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum AncestorState {
    Visiting,
    Outside,
    Inside(usize),
}

/// Pure, cycle-safe resolver mapping matched MFT records to paths relative to
/// `root_ref`, honoring an optional `max_depth` (`0` = direct children of root).
#[cfg(any(windows, test))]
fn resolve_subtree_matches(
    root_ref: u64,
    dirs: &HashMap<u64, (u64, OsString)>,
    candidates: &[NtfsMftEntry],
    max_depth: Option<usize>,
) -> Vec<NtfsSubtreeMatch> {
    let mut memo: HashMap<u64, AncestorState> = HashMap::new();
    memo.insert(root_ref, AncestorState::Inside(0));
    let mut out = Vec::new();

    for entry in candidates {
        if entry.file_ref == root_ref {
            continue;
        }
        let Some(parent_depth) = resolve_dir_depth(entry.parent_ref, root_ref, dirs, &mut memo)
        else {
            continue;
        };
        if max_depth.is_some_and(|cap| parent_depth > cap) {
            continue;
        }
        let mut components = Vec::with_capacity(parent_depth + 1);
        components.push(entry.name.clone());
        let mut cur = entry.parent_ref;
        let mut hops = 0usize;
        let mut intact = true;
        while cur != root_ref {
            if hops > parent_depth {
                intact = false;
                break;
            }
            let Some((next_parent, dir_name)) = dirs.get(&cur) else {
                intact = false;
                break;
            };
            components.push(dir_name.clone());
            cur = *next_parent;
            hops += 1;
        }
        if !intact {
            continue;
        }
        components.reverse();
        out.push(NtfsSubtreeMatch {
            relative_components: components,
            attributes: entry.attributes,
        });
    }
    out
}

#[cfg(any(windows, test))]
fn resolve_dir_depth(
    dir_ref: u64,
    root_ref: u64,
    dirs: &HashMap<u64, (u64, OsString)>,
    memo: &mut HashMap<u64, AncestorState>,
) -> Option<usize> {
    if let Some(&state) = memo.get(&dir_ref) {
        return match state {
            AncestorState::Inside(depth) => Some(depth),
            AncestorState::Outside | AncestorState::Visiting => None,
        };
    }
    // Iterative chain walk avoids stack overflow on arbitrarily deep trees.
    let mut chain = Vec::new();
    let mut cur = dir_ref;
    let resolved = loop {
        if let Some(&state) = memo.get(&cur) {
            break match state {
                AncestorState::Inside(depth) => Some(depth),
                AncestorState::Outside | AncestorState::Visiting => None,
            };
        }
        let Some(&(parent_ref, _)) = dirs.get(&cur) else {
            break None;
        };
        if parent_ref == cur {
            memo.insert(cur, AncestorState::Outside);
            break None;
        }
        memo.insert(cur, AncestorState::Visiting);
        chain.push(cur);
        if parent_ref == root_ref {
            break Some(0);
        }
        cur = parent_ref;
    };

    match resolved {
        Some(mut base_depth) => {
            for node in chain.into_iter().rev() {
                base_depth += 1;
                memo.insert(node, AncestorState::Inside(base_depth));
            }
            Some(base_depth)
        }
        None => {
            for node in chain {
                memo.insert(node, AncestorState::Outside);
            }
            None
        }
    }
}

/// Enumerate every entry on the local NTFS volume containing `path` regardless
/// of [`OPT_IN_ENV`] (callers should prefer [`enumerate_volume_if_opted_in`]).
#[cfg(windows)]
pub fn enumerate_volume(path: &Path) -> io::Result<Vec<NtfsMftEntry>> {
    let cancel = AtomicBool::new(false);
    let mut entries = Vec::new();
    stream_volume_entries(path, &cancel, |entry| entries.push(entry))?;
    Ok(entries)
}

#[cfg(windows)]
fn stream_volume_entries(
    path: &Path,
    cancel: &AtomicBool,
    mut on_entry: impl FnMut(NtfsMftEntry),
) -> io::Result<()> {
    use std::fs::OpenOptions;
    use std::mem::{offset_of, size_of};
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    use std::slice;

    use windows::Win32::Foundation::{ERROR_HANDLE_EOF, HANDLE, WIN32_ERROR};
    use windows::Win32::Storage::FileSystem::{
        FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    use windows::Win32::System::Ioctl::{
        FSCTL_ENUM_USN_DATA, FSCTL_GET_NTFS_VOLUME_DATA, MFT_ENUM_DATA_V0, NTFS_VOLUME_DATA_BUFFER,
        USN_RECORD_V2,
    };
    use windows::Win32::System::IO::DeviceIoControl;

    let drive_letter = extract_drive_letter(path).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "NTFS MFT scan requires a local drive-letter path",
        )
    })?;
    let volume_path = format!(r"\\.\{drive_letter}:");
    let volume = OpenOptions::new()
        .access_mode(FILE_READ_DATA.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .open(&volume_path)?;
    let handle = HANDLE(volume.as_raw_handle());

    // Verify this volume is actually NTFS before issuing USN enumeration.
    let mut vol_data = NTFS_VOLUME_DATA_BUFFER::default();
    let mut returned = 0u32;
    // SAFETY: `handle` is an open volume handle and `vol_data` is writable for its size.
    unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_NTFS_VOLUME_DATA,
            None,
            0,
            Some((&mut vol_data as *mut NTFS_VOLUME_DATA_BUFFER).cast()),
            size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{volume_path} is not an accessible NTFS volume"),
        )
    })?;

    let mut med = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: i64::MAX,
    };
    let mut buffer = vec![0u64; 256 * 1024 / 8]; // 256 KiB aligned buffer

    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let mut bytes_returned = 0u32;
        // SAFETY: `med` and `buffer` are valid, aligned, and exclusively borrowed.
        let status = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_ENUM_USN_DATA,
                Some((&med as *const MFT_ENUM_DATA_V0).cast()),
                size_of::<MFT_ENUM_DATA_V0>() as u32,
                Some(buffer.as_mut_ptr().cast()),
                (buffer.len() * 8) as u32,
                Some(&mut bytes_returned),
                None,
            )
        };
        if let Err(err) = status {
            if WIN32_ERROR::from_error(&err) == Some(ERROR_HANDLE_EOF) {
                break;
            }
            return Err(io::Error::from(err));
        }
        let total_bytes = bytes_returned as usize;
        if total_bytes <= 8 {
            break;
        }
        // First 8 bytes hold the next `StartFileReferenceNumber` cursor.
        med.StartFileReferenceNumber = buffer[0];
        let raw_bytes: &[u8] =
            // SAFETY: `buffer` is initialized for `total_bytes <= buffer.len() * 8`.
            unsafe { slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), total_bytes) };
        let mut offset = 8usize;
        while offset + size_of::<USN_RECORD_V2>() <= total_bytes {
            // SAFETY: `USN_RECORD_V2` records are 8-byte aligned within `buffer`
            // and bounds-checked against `total_bytes`.
            let record = unsafe { &*(raw_bytes.as_ptr().add(offset).cast::<USN_RECORD_V2>()) };
            let rec_len = record.RecordLength as usize;
            if rec_len < size_of::<USN_RECORD_V2>() || offset + rec_len > total_bytes {
                break;
            }
            if record.MajorVersion == 2 {
                let name_offset = record.FileNameOffset as usize;
                let name_len = record.FileNameLength as usize;
                let min_offset = offset_of!(USN_RECORD_V2, FileName);
                if name_offset >= min_offset
                    && name_len > 0
                    && name_len.is_multiple_of(2)
                    && name_offset + name_len <= rec_len
                {
                    let name_ptr =
                        // SAFETY: range verified inside `raw_bytes[offset..offset + rec_len]`.
                        unsafe { raw_bytes.as_ptr().add(offset + name_offset).cast::<u16>() };
                    let wide = unsafe { slice::from_raw_parts(name_ptr, name_len / 2) };
                    on_entry(NtfsMftEntry {
                        file_ref: record.FileReferenceNumber,
                        parent_ref: record.ParentFileReferenceNumber,
                        attributes: record.FileAttributes,
                        name: OsString::from_wide(wide),
                    });
                }
            }
            offset += rec_len;
        }
    }

    Ok(())
}

#[cfg(not(windows))]
pub fn enumerate_volume(_path: &Path) -> io::Result<Vec<NtfsMftEntry>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "NTFS MFT scan is only supported on Windows",
    ))
}

#[cfg(windows)]
fn extract_drive_letter(path: &Path) -> Option<char> {
    use std::path::{Component, Prefix};
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(letter as char),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default_fails_closed_with_unsupported() {
        // Without setting QUICKTHORN_NTFS_MFT_SCAN, opt-in guard returns Unsupported
        // unless the host explicitly opted in.
        if !is_opted_in() {
            let err = enumerate_volume_if_opted_in(Path::new(".")).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::Unsupported);
            let cancel = AtomicBool::new(false);
            let err =
                find_subtree_if_opted_in(Path::new("."), &cancel, None, false, |_, _, _| true)
                    .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        }
    }

    #[test]
    fn resolve_subtree_matches_filters_root_depth_and_cycles() {
        let mut dirs = HashMap::new();
        // Volume root 5 -> target root 10 -> sub 20 -> deep 30
        dirs.insert(5, (5, OsString::from(".")));
        dirs.insert(10, (5, OsString::from("target")));
        dirs.insert(20, (10, OsString::from("sub")));
        dirs.insert(30, (20, OsString::from("deep")));
        // Sibling outside target root
        dirs.insert(40, (5, OsString::from("other")));
        // Cycle 50 <-> 51 (must terminate without looping)
        dirs.insert(50, (51, OsString::from("cyc_a")));
        dirs.insert(51, (50, OsString::from("cyc_b")));

        let candidates = vec![
            NtfsMftEntry {
                file_ref: 100,
                parent_ref: 10,
                attributes: 0,
                name: OsString::from("top.txt"),
            },
            NtfsMftEntry {
                file_ref: 101,
                parent_ref: 20,
                attributes: 0,
                name: OsString::from("mid.txt"),
            },
            NtfsMftEntry {
                file_ref: 102,
                parent_ref: 30,
                attributes: 0,
                name: OsString::from("leaf.txt"),
            },
            NtfsMftEntry {
                file_ref: 103,
                parent_ref: 40,
                attributes: 0,
                name: OsString::from("outside.txt"),
            },
            NtfsMftEntry {
                file_ref: 104,
                parent_ref: 50,
                attributes: 0,
                name: OsString::from("cycle.txt"),
            },
            NtfsMftEntry {
                file_ref: 105,
                parent_ref: 999,
                attributes: 0,
                name: OsString::from("orphan.txt"),
            },
        ];

        let all = resolve_subtree_matches(10, &dirs, &candidates, None);
        let paths: Vec<Vec<String>> = all
            .iter()
            .map(|m| {
                m.relative_components
                    .iter()
                    .map(|c| c.to_string_lossy().into_owned())
                    .collect()
            })
            .collect();
        assert_eq!(
            paths,
            vec![
                vec!["top.txt"],
                vec!["sub", "mid.txt"],
                vec!["sub", "deep", "leaf.txt"],
            ]
        );

        let depth1 = resolve_subtree_matches(10, &dirs, &candidates, Some(1));
        assert_eq!(depth1.len(), 2);
        assert_eq!(
            depth1[0].relative_components,
            vec![OsString::from("top.txt")]
        );
        assert_eq!(
            depth1[1].relative_components,
            vec![OsString::from("sub"), OsString::from("mid.txt")]
        );
    }

    #[cfg(windows)]
    #[test]
    fn extract_drive_letter_handles_standard_and_verbatim_paths() {
        assert_eq!(extract_drive_letter(Path::new(r"S:\archive")), Some('S'));
        assert_eq!(
            extract_drive_letter(Path::new(r"\\?\C:\Windows")),
            Some('C')
        );
        assert_eq!(extract_drive_letter(Path::new(r"\\server\share\a")), None);
        assert_eq!(extract_drive_letter(Path::new("relative/path")), None);
    }

    #[cfg(windows)]
    #[test]
    fn unprivileged_volume_probe_returns_clean_io_error_without_panic() {
        // Either succeeds (when running elevated) or fails cleanly with
        // PermissionDenied / Unsupported — never panics.
        let result = enumerate_volume(Path::new(r"C:\"));
        if let Err(err) = result {
            assert!(
                matches!(
                    err.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
                ),
                "unexpected error kind: {err:?}"
            );
        }
    }
}
