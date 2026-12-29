//! Native Windows `$Recycle.Bin` fast path for local fixed NTFS/ReFS volumes.
//!
//! Windows Shell's `IFileOperation` processes individual files through COM
//! item-parsing, per-item shell bookkeeping, and sequential directory sizing
//! (~60–75 ms per file, ~5 s for a single 5k-file folder). On local fixed
//! NTFS/ReFS volumes where Windows has already initialized `$Recycle.Bin\<SID>`
//! and enabled recycling with sufficient remaining quota, we can write the
//! standard Windows 10/11 Version-2 `$I<id><ext>` metadata file and atomically
//! rename the target to `$R<id><ext>` with `MoveFileExW(..., 0)`, followed by a
//! single `SHChangeNotify(SHCNE_UPDATEDIR)` per batch.
//!
//! Any target that does not qualify — disabled Recycle Bin (`NukeOnDelete`),
//! unknown or exceeded quota, uninitialized `$Recycle.Bin\<SID>`, non-NTFS/ReFS,
//! UNC/network or removable volume, verbatim-only path, or `AccessDenied`
//! (needing UAC consent elevation per ADR-0160) — transparently falls back to
//! `IFileOperation`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{c_void, OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, FILETIME, MAX_PATH};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, REG_DWORD, REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::{
    SHChangeNotify, SHQueryRecycleBinW, SHCNE_UPDATEDIR, SHCNF_PATHW, SHQUERYRBINFO,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_NOT_READY, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDriveTypeW, GetVolumeInformationW,
    GetVolumeNameForVolumeMountPointW, GetVolumePathNamesForVolumeNameW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::super::inventory::{
    TrashIdentityProof, TrashInventoryItem, TrashItemKey, TrashItemKind, TrashItemRef,
    TrashRestoreOutcome, TrashRestoreTarget,
};
use super::super::restore::{
    create_missing_parents_under_existing_ancestor, RecreatedParentsGuard, TrashPurgeError,
    TrashReceipt, TrashRestoreError, WindowsTrashReceipt,
};
use super::super::TrashMoveOutcome;
use super::{
    encode_windows_key, filetime_to_unix_secs, resolve_windows_target_path, Outcome,
    RECYCLE_SOURCE_ID, RECYCLE_SOURCE_LABEL,
};

const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
const DRIVE_FIXED: u32 = 3;
const DRIVE_CDROM: u32 = 5;
const FVE_E_LOCKED_VOLUME: u32 = 0x8031_0000;
/// Records one worker reads before it reports them.
const READ_CHUNK: usize = 256;
const DOLLAR_I_VERSION_1: u64 = 1;
const DOLLAR_I_VERSION_2: u64 = 2;
const DOLLAR_I_V1_MIN_LEN: usize = 544;
const DOLLAR_I_V2_HEADER_LEN: usize = 28;
const BASE36_CHARS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const MAX_ID_ATTEMPTS: usize = 16;

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Parsed metadata from a Windows Recycle Bin `$I*` sidecar file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DollarIMeta {
    pub(super) original_path: PathBuf,
    pub(super) native_name: OsString,
    pub(super) size_bytes: u64,
    pub(super) deleted_at_secs: Option<i64>,
    pub(super) raw_deleted_at: Option<String>,
}

/// Derive the sibling `$I*` path for a Recycle Bin `$R*` parsing name.
pub(super) fn companion_i_path(r_path: &Path) -> Option<PathBuf> {
    let parent = r_path.parent()?;
    let file_name = r_path.file_name()?;
    let mut wide: Vec<u16> = file_name.encode_wide().collect();
    if wide.len() < 3 {
        return None;
    }
    if wide[0] != b'$' as u16 || (wide[1] != b'R' as u16 && wide[1] != b'r' as u16) {
        return None;
    }
    wide[1] = b'I' as u16;
    Some(parent.join(OsString::from_wide(&wide)))
}

/// Encode a Windows 10/11 Version-2 `$I` metadata record.
pub(super) fn encode_dollar_i_v2(
    original_dos_path: &OsStr,
    size_bytes: u64,
    filetime_ticks: u64,
) -> Vec<u8> {
    let mut wide: Vec<u16> = original_dos_path.encode_wide().collect();
    wide.push(0);
    let char_count = wide.len() as u32;
    let mut out = Vec::with_capacity(DOLLAR_I_V2_HEADER_LEN + wide.len() * 2);
    out.extend_from_slice(&DOLLAR_I_VERSION_2.to_le_bytes());
    out.extend_from_slice(&size_bytes.to_le_bytes());
    out.extend_from_slice(&filetime_ticks.to_le_bytes());
    out.extend_from_slice(&char_count.to_le_bytes());
    for unit in wide {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Parse a Windows `$I` metadata record (Version 2 or legacy Version 1).
pub(super) fn parse_dollar_i_bytes(bytes: &[u8]) -> Option<DollarIMeta> {
    if bytes.len() < 24 {
        return None;
    }
    let version = u64::from_le_bytes(bytes[0..8].try_into().ok()?);
    let size_bytes = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let ticks = u64::from_le_bytes(bytes[16..24].try_into().ok()?);

    let wide_units: Vec<u16> = match version {
        DOLLAR_I_VERSION_2 => {
            if bytes.len() < DOLLAR_I_V2_HEADER_LEN {
                return None;
            }
            let char_count = u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize;
            let byte_len = char_count.checked_mul(2)?;
            let end = DOLLAR_I_V2_HEADER_LEN.checked_add(byte_len)?;
            if end > bytes.len() || char_count == 0 {
                return None;
            }
            let mut units = Vec::with_capacity(char_count);
            for chunk in bytes[DOLLAR_I_V2_HEADER_LEN..end].as_chunks::<2>().0 {
                let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
                if unit == 0 {
                    break;
                }
                units.push(unit);
            }
            units
        }
        DOLLAR_I_VERSION_1 => {
            if bytes.len() < DOLLAR_I_V1_MIN_LEN {
                return None;
            }
            let mut units = Vec::with_capacity(260);
            for chunk in bytes[24..DOLLAR_I_V1_MIN_LEN].as_chunks::<2>().0 {
                let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
                if unit == 0 {
                    break;
                }
                units.push(unit);
            }
            units
        }
        _ => return None,
    };

    if wide_units.is_empty() {
        return None;
    }
    let original_os = OsString::from_wide(&wide_units);
    let original_path = PathBuf::from(&original_os);
    let native_name = original_path.file_name()?.to_os_string();
    let ft = FILETIME {
        dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let deleted_at_secs = filetime_to_unix_secs(ft);
    // Windows Shell's `PKEY_RECYCLE_DATE_DELETED` truncates `$I` FILETIME values
    // to whole seconds (10_000_000 ticks), so normalize to whole-second ticks to
    // keep disk-parsed proofs identical to COM-enumerated proofs.
    let shell_ticks = (ticks / 10_000_000) * 10_000_000;
    let raw_deleted_at = (shell_ticks != 0).then(|| format!("ft:{shell_ticks}"));
    Some(DollarIMeta {
        original_path,
        native_name,
        size_bytes,
        deleted_at_secs,
        raw_deleted_at,
    })
}

/// Read and parse the `$I` sidecar for an `$R` parsing name, returning a
/// [`TrashInventoryItem`] compatible with shell enumeration.
pub(super) fn read_recycle_item_from_disk(r_parsing_name: &OsStr) -> Option<TrashInventoryItem> {
    let r_path = Path::new(r_parsing_name);
    let r_meta = fs::symlink_metadata(r_path).ok()?;
    let kind = if r_meta.file_type().is_symlink() {
        TrashItemKind::Symlink
    } else if r_meta.is_dir() {
        TrashItemKind::Directory
    } else {
        TrashItemKind::File
    };
    read_recycle_record(r_path, kind)
}

/// The row for an `$R` item whose kind is already known, from its `$I` record.
fn read_recycle_record(r_path: &Path, kind: TrashItemKind) -> Option<TrashInventoryItem> {
    read_record_from(&File::open(companion_i_path(r_path)?).ok()?, r_path, kind)
}

fn read_record_from(
    mut file: &File,
    r_path: &Path,
    kind: TrashItemKind,
) -> Option<TrashInventoryItem> {
    // A record is some 100-600 bytes: one read, without asking for the size.
    let mut record = [0u8; 4096];
    let len = file.read(&mut record).ok()?;
    let meta = if len < record.len() {
        parse_dollar_i_bytes(&record[..len])?
    } else {
        let mut long = record.to_vec();
        file.read_to_end(&mut long).ok()?;
        parse_dollar_i_bytes(&long)?
    };
    Some(TrashInventoryItem {
        key: encode_windows_key(r_path.as_os_str()),
        native_name: meta.native_name,
        original_path: Some(meta.original_path),
        deleted_at_secs: meta.deleted_at_secs,
        raw_deleted_at: meta.raw_deleted_at,
        size_bytes: Some(meta.size_bytes),
        kind,
        source_id: RECYCLE_SOURCE_ID.to_string(),
        source_label: RECYCLE_SOURCE_LABEL.to_string(),
    })
}

/// Every Recycle Bin folder of the current user, or `None` when some deleted
/// items may live where only the shell can find them: a redirected known folder
/// (its bin sits on the share) or a volume that is not NTFS/ReFS.
fn recycle_dirs() -> Option<Vec<PathBuf>> {
    let sid = current_user_sid()?;
    if has_redirected_folder_bins()? {
        return None;
    }
    let mut dirs = Vec::new();
    for root in local_volume_roots()? {
        let root_w = to_wide_nul(root.as_os_str());
        // SAFETY: `root_w` is NUL-terminated UTF-16.
        if unsafe { GetDriveTypeW(root_w.as_ptr()) } == DRIVE_CDROM {
            continue;
        }
        // Canonical for the spelling on disk (`$RECYCLE.BIN` on some volumes),
        // which the shell uses in the names that become item keys.
        match fs::canonicalize(root.join("$Recycle.Bin")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            // An empty card reader or a locked volume holds nothing readable.
            Err(error)
                if matches!(
                    error.raw_os_error().map(|code| code as u32),
                    Some(ERROR_NOT_READY | FVE_E_LOCKED_VOLUME)
                ) =>
            {
                continue
            }
            Err(_) => return None,
            Ok(_) if !is_ntfs_or_refs(&root_w) => return None,
            Ok(bin) => dirs.push(root.join(bin.file_name()?).join(sid)),
        }
    }
    Some(dirs)
}

/// Whether Windows keeps a bin for a known folder moved to a network share.
fn has_redirected_folder_bins() -> Option<bool> {
    let key_w = to_wide_nul_str(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\KnownFolder",
    );
    let mut hkey = HKEY::default();
    // SAFETY: NUL-terminated UTF-16 subkey; `hkey` closed below.
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    };
    if opened == ERROR_FILE_NOT_FOUND {
        return Some(false);
    }
    if opened.is_err() {
        return None;
    }
    let mut subkeys = 0u32;
    // SAFETY: `hkey` is open and `subkeys` outlives the call.
    let queried = unsafe {
        RegQueryInfoKeyW(
            hkey,
            None,
            None,
            None,
            Some(&mut subkeys),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
    };
    // SAFETY: closes the key opened above.
    let _ = unsafe { RegCloseKey(hkey) };
    queried.is_ok().then_some(subkeys != 0)
}

/// One mount path per local volume, a drive letter when it has one. Network
/// and `subst` drives are not volumes, so nothing is listed twice.
fn local_volume_roots() -> Option<Vec<PathBuf>> {
    struct FindGuard(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for FindGuard {
        fn drop(&mut self) {
            // SAFETY: closes the valid handle returned by `FindFirstVolumeW`.
            unsafe { FindVolumeClose(self.0) };
        }
    }
    let mut volume = [0u16; MAX_PATH as usize];
    // SAFETY: the buffer length matches `volume.len()`.
    let find = unsafe { FindFirstVolumeW(volume.as_mut_ptr(), volume.len() as u32) };
    if find == INVALID_HANDLE_VALUE {
        return None;
    }
    let find = FindGuard(find);
    let mut roots = Vec::new();
    loop {
        let mut paths = vec![0u16; 4096];
        let mut needed = 0u32;
        // SAFETY: `volume` is NUL-terminated; the length matches `paths`.
        if unsafe {
            GetVolumePathNamesForVolumeNameW(
                volume.as_ptr(),
                paths.as_mut_ptr(),
                paths.len() as u32,
                &mut needed,
            )
        } == 0
        {
            return None;
        }
        let mounts: Vec<PathBuf> = paths
            .split(|&unit| unit == 0)
            .take_while(|path| !path.is_empty())
            .map(|path| PathBuf::from(OsString::from_wide(path)))
            .collect();
        let letter = mounts.iter().position(|path| path.as_os_str().len() == 3);
        // A volume mounted nowhere (EFI, recovery) cannot be recycled from.
        roots.extend(mounts.into_iter().nth(letter.unwrap_or(0)));
        // SAFETY: `find.0` is open; the buffer length matches `volume.len()`.
        if unsafe { FindNextVolumeW(find.0, volume.as_mut_ptr(), volume.len() as u32) } == 0 {
            let done =
                io::Error::last_os_error().raw_os_error() == Some(ERROR_NO_MORE_FILES as i32);
            return done.then_some(roots);
        }
    }
}

pub(super) struct DirectListing {
    pub(super) malformed: u64,
    pub(super) cancelled: bool,
}

/// List the Recycle Bin from disk. `None` means nothing was reported and the
/// caller must ask the shell, which is complete but needs ~18 s before its
/// first item on a 66,000-item bin.
pub(super) fn list_recycle_bin(
    cancel: &AtomicBool,
    on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
) -> Option<DirectListing> {
    list_recycle_dirs(&recycle_dirs()?, cancel, on_batch)
}

fn list_recycle_dirs(
    dirs: &[PathBuf],
    cancel: &AtomicBool,
    on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
) -> Option<DirectListing> {
    // An item is a `$R*` entry; its `$I*` record is looked up below. A `$I*`
    // left without its `$R*` is not an item, to the shell either.
    let mut found: Vec<(PathBuf, TrashItemKind, i64)> = Vec::new();
    for dir in dirs {
        let mut reader = match crate::dir_enum::BulkDirReader::open(dir) {
            Ok(reader) => reader,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let first = found.len();
        // Name after `$I` -> when the record was written, i.e. the deletion.
        let mut deleted: HashMap<Vec<u16>, i64> = HashMap::new();
        reader
            .for_each_raw_cancellable(cancel, |entry| {
                const NAME_SURROGATE: u32 = 0x2000_0000;
                let [dollar, letter, id @ ..] = entry.name_wide else {
                    return;
                };
                if *dollar != u16::from(b'$') || id.is_empty() {
                    return;
                }
                match u8::try_from(*letter) {
                    Ok(b'I' | b'i') => {
                        deleted.insert(id.to_vec(), entry.last_write);
                    }
                    Ok(b'R' | b'r') => {
                        let kind = if entry.reparse_tag & NAME_SURROGATE != 0 {
                            TrashItemKind::Symlink
                        } else if entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                            TrashItemKind::Directory
                        } else {
                            TrashItemKind::File
                        };
                        found.push((dir.join(OsString::from_wide(entry.name_wide)), kind, 0));
                    }
                    _ => {}
                }
            })
            .ok()?;
        for (path, _, when) in &mut found[first..] {
            let name = path.file_name().unwrap_or_default().encode_wide().skip(2);
            *when = deleted
                .get(&name.collect::<Vec<u16>>())
                .copied()
                .unwrap_or(0);
        }
    }
    // Newest first: a caller can show the first batches while the rest is read.
    found.sort_unstable_by_key(|(_, _, when)| std::cmp::Reverse(*when));

    let cursor = std::sync::atomic::AtomicUsize::new(0);
    let malformed = AtomicU64::new(0);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..found.len().div_ceil(READ_CHUNK).min(8) {
            let tx = tx.clone();
            let (found, cursor, malformed) = (&found, &cursor, &malformed);
            scope.spawn(move || {
                while !cancel.load(Ordering::Relaxed) {
                    let start = cursor.fetch_add(READ_CHUNK, Ordering::Relaxed);
                    let Some(rest) = found.get(start..).filter(|rest| !rest.is_empty()) else {
                        break;
                    };
                    let mut batch = Vec::with_capacity(READ_CHUNK);
                    for (path, kind, _) in rest.iter().take(READ_CHUNK) {
                        match read_recycle_record(path, *kind) {
                            Some(row) => batch.push(row),
                            // Restored or purged since the folder was read.
                            None if fs::symlink_metadata(path).is_err() => {}
                            None => {
                                malformed.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    if tx.send(batch).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for batch in rx {
            on_batch(batch);
        }
    });
    Some(DirectListing {
        malformed: malformed.into_inner(),
        cancelled: cancel.load(Ordering::Relaxed),
    })
}

/// Current process user's SID string (e.g. `S-1-5-21-...`), cached once.
fn current_user_sid() -> Option<&'static str> {
    static SID: OnceLock<Option<String>> = OnceLock::new();
    SID.get_or_init(query_current_user_sid).as_deref()
}

fn query_current_user_sid() -> Option<String> {
    let mut token = std::ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `token` is closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    struct TokenGuard(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for TokenGuard {
        fn drop(&mut self) {
            // SAFETY: closes valid handle returned by `OpenProcessToken`.
            unsafe { CloseHandle(self.0) };
        }
    }
    let _guard = TokenGuard(token);

    let mut needed: u32 = 0;
    // SAFETY: length query with null buffer and zero length.
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 || needed > 64 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` has length `needed` bytes.
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return None;
    }
    if buf.len() < std::mem::size_of::<TOKEN_USER>() {
        return None;
    }
    // SAFETY: `TokenUser` fills a `TOKEN_USER` structure at the start of `buf`.
    let user = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<TOKEN_USER>()) };
    if user.User.Sid.is_null() {
        return None;
    }
    let mut sid_ptr: *mut u16 = std::ptr::null_mut();
    // SAFETY: `user.User.Sid` points into `buf`; `sid_ptr` is freed via `LocalFree`.
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid_ptr) } == 0 || sid_ptr.is_null() {
        return None;
    }
    // SAFETY: `sid_ptr` is a NUL-terminated UTF-16 string allocated by `LocalAlloc`.
    let sid = unsafe {
        let mut len = 0usize;
        while *sid_ptr.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(sid_ptr, len));
        LocalFree(sid_ptr.cast::<c_void>());
        s
    };
    (!sid.is_empty()).then_some(sid)
}

fn to_wide_nul(s: &OsStr) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_wide().collect();
    wide.push(0);
    wide
}

fn to_wide_nul_str(s: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    wide
}

fn reg_read_dword(subkey: &str, value_name: &str) -> Option<u32> {
    let key_w = to_wide_nul_str(subkey);
    let val_w = to_wide_nul_str(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: NUL-terminated UTF-16 subkey; `hkey` closed below.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    }
    .is_err()
    {
        return None;
    }
    let mut kind = REG_VALUE_TYPE::default();
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: `data` is 4 bytes and `size` matches.
    let res = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(std::ptr::from_mut(&mut data).cast::<u8>()),
            Some(&mut size),
        )
    };
    // SAFETY: closes handle opened by `RegOpenKeyExW`.
    let _ = unsafe { RegCloseKey(hkey) };
    if res.is_ok() && kind == REG_DWORD && size == 4 {
        Some(data)
    } else {
        None
    }
}

/// Local fixed NTFS/ReFS Recycle Bin target for one drive letter.
struct VolumeRecycleState {
    recycle_dir: PathBuf,
    max_bytes: u64,
    remaining_quota: u64,
    /// Whether `remaining_quota` reflects an exact `$Recycle.Bin` measurement
    /// (true) or a provisional cold-start ceiling while the background scan runs.
    exact: bool,
}

/// Items up to this size (and <= 1/16 of `MaxCapacity`) proceed immediately on
/// a cold cache while a single background thread measures exact `$Recycle.Bin`
/// usage, so deleting a handful of files never stalls for seconds behind a
/// populated Recycle Bin.
const PROVISIONAL_ITEM_MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone)]
struct CachedVolumeQuota {
    max_bytes: u64,
    used_bytes: u64,
    /// Bytes recycled by Quickthorn while a background scan was in flight.
    pending_added: u64,
    /// `last_write_time` of `$Recycle.Bin\<SID>` matching `used_bytes`.
    recycle_dir_mtime: Option<SystemTime>,
    /// True once an exact `$Recycle.Bin` measurement completed.
    exact: bool,
    /// True while a background probe thread is measuring this drive.
    probe_in_flight: bool,
}

struct VolumePolicy {
    recycle_dir: PathBuf,
    max_bytes: u64,
    recycle_dir_mtime: Option<SystemTime>,
}

fn volume_quota_cache() -> &'static (Mutex<HashMap<char, CachedVolumeQuota>>, std::sync::Condvar) {
    static CACHE: OnceLock<(Mutex<HashMap<char, CachedVolumeQuota>>, std::sync::Condvar)> =
        OnceLock::new();
    CACHE.get_or_init(|| (Mutex::new(HashMap::new()), std::sync::Condvar::new()))
}

fn note_volume_recycled_bytes(drive: char, added: u64, recycle_dir: &Path) {
    let new_mtime = fs::symlink_metadata(recycle_dir)
        .ok()
        .and_then(|m| m.modified().ok());
    let mut cache = volume_quota_cache()
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = cache.get_mut(&drive) {
        entry.used_bytes = entry.used_bytes.saturating_add(added);
        if entry.probe_in_flight {
            entry.pending_added = entry.pending_added.saturating_add(added);
        }
        if new_mtime.is_some() {
            entry.recycle_dir_mtime = new_mtime;
        }
    }
}

fn note_volume_purged_bytes(recycle_dir: &Path, freed: u64) {
    let Some(drive) = extract_drive_root(recycle_dir) else {
        return;
    };
    let new_mtime = fs::symlink_metadata(recycle_dir)
        .ok()
        .and_then(|m| m.modified().ok());
    let mut cache = volume_quota_cache()
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = cache.get_mut(&drive) {
        entry.used_bytes = entry.used_bytes.saturating_sub(freed);
        if new_mtime.is_some() {
            entry.recycle_dir_mtime = new_mtime;
        }
    }
}

/// Fast parallel reader for current Recycle Bin byte usage on `recycle_dir`:
/// enumerates `$I*` entries via `BulkDirReader` and reads only the 16-byte
/// header (version + original size) across up to 8 threads (~3x faster than
/// single-threaded `SHQueryRecycleBinW` on populated Recycle Bins, <2 ms on
/// small ones).
fn measure_recycle_bin_usage_fast(recycle_dir: &Path) -> Option<u64> {
    let reader = crate::dir_enum::BulkDirReader::open(recycle_dir).ok()?;
    let mut i_names: Vec<OsString> = Vec::new();
    for entry in reader {
        let entry = entry.ok()?;
        if entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            continue;
        }
        let mut wide = entry.name.encode_wide();
        if wide.next() == Some(b'$' as u16)
            && matches!(wide.next(), Some(c) if c == b'I' as u16 || c == b'i' as u16)
        {
            i_names.push(entry.name.to_os_string());
        }
    }
    if i_names.is_empty() {
        return Some(0);
    }
    let read_size = |name: &OsStr| -> u64 {
        let mut buf = [0u8; 16];
        let Ok(mut file) = File::open(recycle_dir.join(name)) else {
            return 0;
        };
        if file.read_exact(&mut buf).is_err() {
            return 0;
        }
        let version = u64::from_le_bytes([
            buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
        ]);
        if version != 1 && version != 2 {
            return 0;
        }
        u64::from_le_bytes([
            buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
        ])
    };
    if i_names.len() < 32 {
        let mut total = 0u64;
        for name in &i_names {
            total = total.saturating_add(read_size(name));
        }
        return Some(total);
    }
    let workers = i_names.len().min(8);
    let cursor = std::sync::atomic::AtomicUsize::new(0);
    let total = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut local = 0u64;
                loop {
                    let idx = cursor.fetch_add(1, Ordering::Relaxed);
                    let Some(name) = i_names.get(idx) else {
                        break;
                    };
                    local = local.saturating_add(read_size(name));
                }
                if local > 0 {
                    total.fetch_add(local, Ordering::Relaxed);
                }
            });
        }
    });
    Some(total.load(Ordering::Relaxed))
}

fn extract_drive_root(dos_path: &Path) -> Option<char> {
    let s = dos_path.as_os_str();
    let mut wide = s.encode_wide();
    let c0 = wide.next()?;
    let c1 = wide.next()?;
    let c2 = wide.next()?;
    let letter = char::from_u32(u32::from(c0))?;
    if !letter.is_ascii_alphabetic() || c1 != b':' as u16 || c2 != b'\\' as u16 {
        return None;
    }
    Some(letter.to_ascii_uppercase())
}

fn is_inside_recycle_bin(dos_path: &Path) -> bool {
    dos_path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("$Recycle.Bin"))
    })
}

fn is_ntfs_or_refs(root_w: &[u16]) -> bool {
    let mut fs_name = [0u16; 64];
    // SAFETY: callers pass a NUL-terminated root; the buffer length matches.
    if unsafe {
        GetVolumeInformationW(
            root_w.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    } == 0
    {
        return false;
    }
    let fs_len = fs_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(fs_name.len());
    let fs_str = String::from_utf16_lossy(&fs_name[..fs_len]);
    fs_str.eq_ignore_ascii_case("NTFS") || fs_str.eq_ignore_ascii_case("ReFS")
}

fn probe_volume_policy(drive: char) -> Option<VolumePolicy> {
    let sid = current_user_sid()?;
    let root_str = format!("{drive}:\\");
    let root_w = to_wide_nul_str(&root_str);

    // Must be a local fixed drive.
    // SAFETY: `root_w` is NUL-terminated UTF-16.
    if unsafe { GetDriveTypeW(root_w.as_ptr()) } != DRIVE_FIXED {
        return None;
    }

    if !is_ntfs_or_refs(&root_w) {
        return None;
    }

    // Global BitBucket NukeOnDelete check.
    if reg_read_dword(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket",
        "NukeOnDelete",
    )
    .is_some_and(|v| v != 0)
    {
        return None;
    }

    // Resolve volume GUID (`\\?\Volume{guid}\`) -> `{guid}` for per-volume policy.
    let mut vol_guid = [0u16; MAX_PATH as usize];
    // SAFETY: output buffer length matches `vol_guid.len()`.
    if unsafe {
        GetVolumeNameForVolumeMountPointW(
            root_w.as_ptr(),
            vol_guid.as_mut_ptr(),
            vol_guid.len() as u32,
        )
    } == 0
    {
        return None;
    }
    let guid_len = vol_guid
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(vol_guid.len());
    let guid_full = String::from_utf16_lossy(&vol_guid[..guid_len]);
    let start = guid_full.find('{')?;
    let end = guid_full[start..].find('}')? + start + 1;
    let guid = &guid_full[start..end];

    let vol_subkey =
        format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{guid}");
    if reg_read_dword(&vol_subkey, "NukeOnDelete").is_some_and(|v| v != 0) {
        return None;
    }
    let max_capacity_mib = reg_read_dword(&vol_subkey, "MaxCapacity")?;
    if max_capacity_mib == 0 {
        return None;
    }
    let max_bytes = u64::from(max_capacity_mib).saturating_mul(1024 * 1024);

    // Require an already-initialized `$Recycle.Bin\<SID>` folder so Windows
    // always owns initial creation, ACLs, and `desktop.ini`.
    let recycle_dir = PathBuf::from(format!("{drive}:\\$Recycle.Bin\\{sid}"));
    let rb_meta = fs::symlink_metadata(&recycle_dir).ok()?;
    if !rb_meta.is_dir() {
        return None;
    }
    Some(VolumePolicy {
        recycle_dir,
        max_bytes,
        recycle_dir_mtime: rb_meta.modified().ok(),
    })
}

fn measure_volume_recycle_bytes(drive: char, recycle_dir: &Path) -> Option<u64> {
    if let Some(bytes) = measure_recycle_bin_usage_fast(recycle_dir) {
        return Some(bytes);
    }
    let root_str = format!("{drive}:\\");
    let root_w = to_wide_nul_str(&root_str);
    let mut rb_info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    // SAFETY: `root_w` is NUL-terminated UTF-16 and `rb_info.cbSize` is initialized.
    if unsafe { SHQueryRecycleBinW(PCWSTR(root_w.as_ptr()), &mut rb_info) }.is_err() {
        return None;
    }
    Some(u64::try_from(rb_info.i64Size).unwrap_or(u64::MAX))
}

fn spawn_background_quota_probe(drive: char, recycle_dir: PathBuf, max_bytes: u64) {
    let spawned = std::thread::Builder::new()
        .name(format!("quickthorn-rb-quota-{drive}"))
        .spawn(move || {
            let measured = measure_volume_recycle_bytes(drive, &recycle_dir);
            let after_mtime = fs::symlink_metadata(&recycle_dir)
                .ok()
                .and_then(|m| m.modified().ok());
            let (lock, cvar) = volume_quota_cache();
            let mut cache = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(bytes) = measured {
                let pending_added = cache.get(&drive).map_or(0, |entry| entry.pending_added);
                cache.insert(
                    drive,
                    CachedVolumeQuota {
                        max_bytes,
                        used_bytes: bytes.saturating_add(pending_added),
                        pending_added: 0,
                        recycle_dir_mtime: after_mtime,
                        exact: true,
                        probe_in_flight: false,
                    },
                );
            } else if let Some(entry) = cache.get_mut(&drive) {
                entry.probe_in_flight = false;
            }
            cvar.notify_all();
        });
    if spawned.is_err() {
        let (lock, cvar) = volume_quota_cache();
        let mut cache = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = cache.get_mut(&drive) {
            entry.probe_in_flight = false;
        }
        cvar.notify_all();
    }
}

/// Fast non-blocking volume check (< 0.2 ms): verifies Recycle Bin policy and
/// directory presence synchronously, reuses the exact cached usage whenever
/// `$Recycle.Bin\<SID>`'s modification time is unchanged, and starts a single
/// background usage scan on cold start or external modification so deleting a
/// few files never stalls behind a heavily populated Recycle Bin.
fn probe_volume_recycle(drive: char) -> Option<VolumeRecycleState> {
    let policy = probe_volume_policy(drive)?;
    let mut spawn_bg = false;
    let state = {
        let mut cache = volume_quota_cache()
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = cache.get_mut(&drive) {
            cached.max_bytes = policy.max_bytes;
            let mtime_unchanged = policy.recycle_dir_mtime.is_some()
                && cached.recycle_dir_mtime == policy.recycle_dir_mtime;
            if cached.exact && mtime_unchanged {
                let remaining = policy.max_bytes.saturating_sub(cached.used_bytes);
                if remaining == 0 {
                    return None;
                }
                return Some(VolumeRecycleState {
                    recycle_dir: policy.recycle_dir,
                    max_bytes: policy.max_bytes,
                    remaining_quota: remaining,
                    exact: true,
                });
            }
            if !cached.probe_in_flight {
                cached.probe_in_flight = true;
                cached.pending_added = 0;
                cached.exact = false;
                cached.recycle_dir_mtime = policy.recycle_dir_mtime;
                spawn_bg = true;
            }
            let remaining = policy.max_bytes.saturating_sub(cached.used_bytes);
            VolumeRecycleState {
                recycle_dir: policy.recycle_dir.clone(),
                max_bytes: policy.max_bytes,
                remaining_quota: if cached.exact {
                    remaining
                } else {
                    policy.max_bytes
                },
                exact: false,
            }
        } else {
            cache.insert(
                drive,
                CachedVolumeQuota {
                    max_bytes: policy.max_bytes,
                    used_bytes: 0,
                    pending_added: 0,
                    recycle_dir_mtime: policy.recycle_dir_mtime,
                    exact: false,
                    probe_in_flight: true,
                },
            );
            spawn_bg = true;
            VolumeRecycleState {
                recycle_dir: policy.recycle_dir.clone(),
                max_bytes: policy.max_bytes,
                remaining_quota: policy.max_bytes,
                exact: false,
            }
        }
    };
    if spawn_bg {
        spawn_background_quota_probe(drive, policy.recycle_dir, policy.max_bytes);
    }
    Some(state)
}

fn probe_volume_recycle_fresh(drive: char) -> Option<VolumeRecycleState> {
    let policy = probe_volume_policy(drive)?;
    let (lock, cvar) = volume_quota_cache();
    {
        let mut cache = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while cache.get(&drive).is_some_and(|entry| entry.probe_in_flight) {
            let remaining = deadline.checked_duration_since(std::time::Instant::now())?;
            let (next, wait_res) = cvar
                .wait_timeout(cache, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache = next;
            if wait_res.timed_out() && cache.get(&drive).is_some_and(|entry| entry.probe_in_flight)
            {
                return None;
            }
        }
        if let Some(cached) = cache.get(&drive) {
            if cached.exact
                && policy.recycle_dir_mtime.is_some()
                && cached.recycle_dir_mtime == policy.recycle_dir_mtime
            {
                let remaining = policy.max_bytes.saturating_sub(cached.used_bytes);
                if remaining == 0 {
                    return None;
                }
                return Some(VolumeRecycleState {
                    recycle_dir: policy.recycle_dir,
                    max_bytes: policy.max_bytes,
                    remaining_quota: remaining,
                    exact: true,
                });
            }
        }
        cache
            .entry(drive)
            .and_modify(|entry| {
                entry.probe_in_flight = true;
                entry.pending_added = 0;
            })
            .or_insert(CachedVolumeQuota {
                max_bytes: policy.max_bytes,
                used_bytes: 0,
                pending_added: 0,
                recycle_dir_mtime: policy.recycle_dir_mtime,
                exact: false,
                probe_in_flight: true,
            });
    }
    let measured = measure_volume_recycle_bytes(drive, &policy.recycle_dir);
    let after_mtime = fs::symlink_metadata(&policy.recycle_dir)
        .ok()
        .and_then(|m| m.modified().ok())
        .or(policy.recycle_dir_mtime);
    let remaining_quota = {
        let mut cache = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(current_bytes) = measured else {
            if let Some(entry) = cache.get_mut(&drive) {
                entry.probe_in_flight = false;
            }
            cvar.notify_all();
            return None;
        };
        let pending_added = cache.get(&drive).map_or(0, |entry| entry.pending_added);
        let used_bytes = current_bytes.saturating_add(pending_added);
        cache.insert(
            drive,
            CachedVolumeQuota {
                max_bytes: policy.max_bytes,
                used_bytes,
                pending_added: 0,
                recycle_dir_mtime: after_mtime,
                exact: true,
                probe_in_flight: false,
            },
        );
        cvar.notify_all();
        policy.max_bytes.saturating_sub(used_bytes)
    };
    if remaining_quota == 0 {
        return None;
    }

    Some(VolumeRecycleState {
        recycle_dir: policy.recycle_dir,
        max_bytes: policy.max_bytes,
        remaining_quota,
        exact: true,
    })
}

fn needs_exact_quota_check(item_size: u64, max_bytes: u64) -> bool {
    item_size > PROVISIONAL_ITEM_MAX_BYTES || item_size > max_bytes / 16
}

/// Measure a real directory's recursive byte size using `BulkDirReader`,
/// never following symlinks/junctions, aborting early if total exceeds `limit`
/// or any directory fails to read.
fn measure_directory_size_bounded(root: &Path, limit: u64) -> Option<u64> {
    let total = AtomicU64::new(0);
    let abort = AtomicBool::new(false);
    let mut level = vec![root.to_path_buf()];

    while !level.is_empty() {
        if abort.load(Ordering::Relaxed) {
            return None;
        }
        if level.len() == 1 {
            let dir = &level[0];
            let mut next = Vec::new();
            if !scan_one_dir_size(dir, limit, &total, &abort, &mut next) {
                return None;
            }
            level = next;
        } else {
            let workers = level.len().min(8);
            let cursor = std::sync::atomic::AtomicUsize::new(0);
            let next_level = std::sync::Mutex::new(Vec::<PathBuf>::new());
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        let mut local_next = Vec::new();
                        loop {
                            if abort.load(Ordering::Relaxed) {
                                break;
                            }
                            let idx = cursor.fetch_add(1, Ordering::Relaxed);
                            let Some(dir) = level.get(idx) else {
                                break;
                            };
                            if !scan_one_dir_size(dir, limit, &total, &abort, &mut local_next) {
                                abort.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        if !local_next.is_empty() && !abort.load(Ordering::Relaxed) {
                            let mut guard = next_level
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            guard.extend(local_next);
                        }
                    });
                }
            });
            if abort.load(Ordering::Relaxed) {
                return None;
            }
            level = next_level
                .into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    if abort.load(Ordering::Relaxed) {
        None
    } else {
        Some(total.load(Ordering::Relaxed))
    }
}

fn scan_one_dir_size(
    dir: &Path,
    limit: u64,
    total: &AtomicU64,
    abort: &AtomicBool,
    next_dirs: &mut Vec<PathBuf>,
) -> bool {
    let reader = match crate::dir_enum::BulkDirReader::open(dir) {
        Ok(r) => r,
        Err(_) => return false,
    };
    let mut local_bytes = 0u64;
    for entry in reader {
        if abort.load(Ordering::Relaxed) {
            return false;
        }
        let entry = match entry {
            Ok(e) => e,
            Err(_) => return false,
        };
        if entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            // Symlinks / junctions are moved as links, never followed.
            continue;
        }
        if entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            next_dirs.push(dir.join(&*entry.name));
        } else {
            local_bytes = local_bytes.saturating_add(entry.size);
            if local_bytes > limit {
                return false;
            }
        }
    }
    if local_bytes > 0 {
        let prev = total.fetch_add(local_bytes, Ordering::Relaxed);
        if prev.saturating_add(local_bytes) > limit {
            return false;
        }
    }
    true
}

fn current_filetime_ticks() -> u64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    // Match Windows Shell's `PKEY_RECYCLE_DATE_DELETED` whole-second resolution
    // so `$I` timestamps round-trip identically through COM enumeration.
    let ticks_since_unix = dur.as_secs().saturating_mul(10_000_000);
    FILETIME_UNIX_EPOCH_TICKS.saturating_add(ticks_since_unix)
}

/// Extract the Recycle Bin filename suffix (`$I<6><ext>`, `$R<6><ext>`),
/// matching Windows Shell's extension preservation while keeping names bounded.
pub(super) fn recycle_extension(file_name: &OsStr) -> OsString {
    let wide: Vec<u16> = file_name.encode_wide().collect();
    let Some(dot) = wide.iter().rposition(|&u| u == b'.' as u16) else {
        return OsString::new();
    };
    let ext = &wide[dot..];
    // Skip pathological/huge extensions to stay well under MAX_PATH inside $Recycle.Bin.
    if ext.len() <= 1 || ext.len() > 24 {
        return OsString::new();
    }
    OsString::from_wide(ext)
}

fn next_random_id_6(seed_mix: u64) -> [u8; 6] {
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut x = seq
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(seed_mix)
        .wrapping_add(u64::from(std::process::id()).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    // SplitMix64 finalizer for uniform base-36 distribution.
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;

    let mut out = [0u8; 6];
    for slot in &mut out {
        *slot = BASE36_CHARS[(x % 36) as usize];
        x /= 36;
    }
    out
}

/// Changed folders Explorer has not been told about yet.
///
/// One message takes 3-4 ms, several times what restoring a file does. During
/// a burst only one goes out per folder and interval; whoever caused the burst
/// calls [`announce_changes`] when it is over.
#[cfg_attr(test, derive(Default))]
struct Unannounced {
    dirs: BTreeSet<PathBuf>,
    last_told: Option<Instant>,
}

impl Unannounced {
    const INTERVAL: Duration = Duration::from_millis(500);

    /// Note `dir` and return the folders to tell about now, if it is time.
    fn add(&mut self, dir: &Path, now: Instant) -> BTreeSet<PathBuf> {
        self.dirs.insert(dir.to_path_buf());
        let due = self
            .last_told
            .is_none_or(|last| now.saturating_duration_since(last) >= Self::INTERVAL);
        if due {
            self.take(now)
        } else {
            BTreeSet::new()
        }
    }

    fn take(&mut self, now: Instant) -> BTreeSet<PathBuf> {
        if !self.dirs.is_empty() {
            self.last_told = Some(now);
        }
        std::mem::take(&mut self.dirs)
    }
}

fn unannounced() -> std::sync::MutexGuard<'static, Unannounced> {
    static WAITING: Mutex<Unannounced> = Mutex::new(Unannounced {
        dirs: BTreeSet::new(),
        last_told: None,
    });
    WAITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Tell Explorer that `dir` changed: now, or together with the next changes.
fn notify_shell_dir_updated(dir: &Path) {
    let now = unannounced().add(dir, Instant::now());
    now.iter().for_each(|dir| tell_shell_dir_updated(dir));
}

/// Tell Explorer about every change it has not heard of yet.
pub(super) fn announce_changes() {
    let now = unannounced().take(Instant::now());
    now.iter().for_each(|dir| tell_shell_dir_updated(dir));
}

fn tell_shell_dir_updated(dir: &Path) {
    let wide = to_wide_nul(dir.as_os_str());
    // SAFETY: `wide` is NUL-terminated UTF-16 valid for the call.
    unsafe {
        SHChangeNotify(
            SHCNE_UPDATEDIR,
            SHCNF_PATHW,
            Some(wide.as_ptr().cast::<c_void>()),
            None,
        );
    }
}

/// Read `(file_attributes, size)` for all direct children of `dir` in a single
/// `BulkDirReader` pass so flat bulk trash skips per-file `symlink_metadata`.
fn list_parent_attrs_and_sizes(dir: &Path) -> Option<HashMap<OsString, (u32, u64)>> {
    let reader = crate::dir_enum::BulkDirReader::open(dir).ok()?;
    let mut map = HashMap::new();
    for entry in reader {
        let Ok(entry) = entry else {
            continue;
        };
        map.insert(entry.name.to_os_string(), (entry.attributes, entry.size));
    }
    Some(map)
}

struct CachedParentAttrs {
    entries: HashMap<OsString, (u32, u64)>,
    created_at: Instant,
    last_used_at: Instant,
}

const PARENT_CACHE_MAX_DIRS: usize = 8;
const PARENT_CACHE_IDLE_TTL: Duration = Duration::from_secs(2);
const PARENT_CACHE_MAX_AGE: Duration = Duration::from_secs(60);

/// Bounded cross-batch cache of `(file_attributes, size)` maps per source
/// parent directory. Eliminates repeating a full `BulkDirReader` scan on every
/// 512-item trash batch (`9.82M` entries read -> `100k` entries read for 100k
/// flat files). Entries are checked out lock-free during a batch and have each
/// successfully recycled filename removed before returning.
fn shared_parent_attrs_cache() -> &'static Mutex<HashMap<PathBuf, CachedParentAttrs>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedParentAttrs>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn checkout_parent_attrs(parent: &Path) -> Option<CachedParentAttrs> {
    let now = Instant::now();
    let mut cache = shared_parent_attrs_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = cache.remove(parent)?;
    let fresh = now.saturating_duration_since(entry.last_used_at) < PARENT_CACHE_IDLE_TTL
        && now.saturating_duration_since(entry.created_at) < PARENT_CACHE_MAX_AGE;
    fresh.then_some(entry)
}

fn return_parent_attrs(parent: PathBuf, mut entry: CachedParentAttrs) {
    if entry.entries.is_empty() {
        return;
    }
    let now = Instant::now();
    if now.saturating_duration_since(entry.created_at) >= PARENT_CACHE_MAX_AGE {
        return;
    }
    entry.last_used_at = now;
    let mut cache = shared_parent_attrs_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.retain(|_, cached| {
        now.saturating_duration_since(cached.last_used_at) < PARENT_CACHE_IDLE_TTL
            && now.saturating_duration_since(cached.created_at) < PARENT_CACHE_MAX_AGE
    });
    while cache.len() >= PARENT_CACHE_MAX_DIRS {
        let oldest = cache
            .iter()
            .min_by_key(|(_, cached)| cached.last_used_at)
            .map(|(key, _)| key.clone());
        let Some(oldest) = oldest else {
            break;
        };
        cache.remove(&oldest);
    }
    cache.insert(parent, entry);
}

type ParentAttrsCache = HashMap<PathBuf, Option<CachedParentAttrs>>;

struct RecycledOne {
    outcome: Outcome,
    drive: char,
    item_size: u64,
    recycle_dir: PathBuf,
    src_parent: Option<PathBuf>,
}

fn try_recycle_one(
    requested_path: &Path,
    volume_states: &mut HashMap<char, Option<VolumeRecycleState>>,
    parent_cache: &mut ParentAttrsCache,
    use_parent_cache: bool,
    base_ticks: u64,
) -> Option<RecycledOne> {
    requested_path.file_name()?;
    let abs_path = std::path::absolute(requested_path).ok()?;
    let simplified = dunce::simplified(&abs_path);
    // Verbatim-only paths (long paths, trailing dots/spaces, reserved names)
    // stay on the shell path.
    if simplified
        .to_str()
        .is_some_and(|s| s.starts_with(r"\\?\") || s.starts_with(r"\\.\"))
    {
        return None;
    }
    let drive = extract_drive_root(simplified)?;
    if is_inside_recycle_bin(simplified) {
        return None;
    }
    let vol_state = volume_states
        .entry(drive)
        .or_insert_with(|| probe_volume_recycle(drive))
        .as_mut()?;

    let native_name = simplified.file_name()?.to_os_string();
    let cached_stat = if use_parent_cache {
        simplified.parent().and_then(|parent| {
            parent_cache
                .entry(parent.to_path_buf())
                .or_insert_with(|| {
                    checkout_parent_attrs(parent).or_else(|| {
                        let now = Instant::now();
                        list_parent_attrs_and_sizes(parent).map(|entries| CachedParentAttrs {
                            entries,
                            created_at: now,
                            last_used_at: now,
                        })
                    })
                })
                .as_ref()?
                .entries
                .get(&native_name)
                .copied()
        })
    } else {
        None
    };

    let (attrs, file_size) = match cached_stat {
        Some(pair) => pair,
        None => {
            let meta = fs::symlink_metadata(&abs_path).ok()?;
            (meta.file_attributes(), meta.len())
        }
    };
    let is_reparse = attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    let item_size = if is_reparse {
        0
    } else if is_dir {
        measure_directory_size_bounded(&abs_path, vol_state.remaining_quota)?
    } else {
        file_size
    };

    if item_size > vol_state.max_bytes {
        return None;
    }
    if (!vol_state.exact && needs_exact_quota_check(item_size, vol_state.max_bytes))
        || item_size > vol_state.remaining_quota
    {
        // Measure exact usage synchronously for large items on a cold cache or
        // when remaining quota may have been freed externally.
        *vol_state = probe_volume_recycle_fresh(drive)?;
        if item_size > vol_state.remaining_quota {
            return None;
        }
    }

    let ext = recycle_extension(&native_name);
    let ticks = current_filetime_ticks().max(base_ticks);
    let i_bytes = encode_dollar_i_v2(simplified.as_os_str(), item_size, ticks);

    let mut recycled_r: Option<PathBuf> = None;
    for attempt in 0..MAX_ID_ATTEMPTS {
        let id = next_random_id_6(ticks.wrapping_add(attempt as u64));
        let id_str = std::str::from_utf8(&id).unwrap_or("000000");
        let mut i_name = OsString::from("$I");
        i_name.push(id_str);
        i_name.push(&ext);
        let mut r_name = OsString::from("$R");
        r_name.push(id_str);
        r_name.push(&ext);

        let i_path = vol_state.recycle_dir.join(&i_name);
        let r_path = vol_state.recycle_dir.join(&r_name);

        let mut i_file = match File::create_new(&i_path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        };
        if i_file.write_all(&i_bytes).is_err() {
            drop(i_file);
            let _ = fs::remove_file(&i_path);
            break;
        }
        drop(i_file);

        match crate::rename_no_replace(&abs_path, &r_path) {
            Ok(()) => {
                recycled_r = Some(r_path);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&i_path);
                continue;
            }
            Err(_) => {
                let _ = fs::remove_file(&i_path);
                break;
            }
        }
    }

    let r_path = recycled_r?;
    vol_state.remaining_quota = vol_state.remaining_quota.saturating_sub(item_size);
    if use_parent_cache {
        if let Some(parent) = simplified.parent() {
            if let Some(Some(cached)) = parent_cache.get_mut(parent) {
                cached.entries.remove(&native_name);
            }
        }
    }

    let ft = FILETIME {
        dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let receipt = TrashReceipt::windows(
        requested_path.to_path_buf(),
        WindowsTrashReceipt {
            parsing_name: r_path.into_os_string(),
            native_name,
            recycle_original_path: simplified.to_path_buf(),
            deleted_at_secs: filetime_to_unix_secs(ft),
            raw_deleted_at: Some(format!("ft:{ticks}")),
        },
    );
    Some(RecycledOne {
        outcome: Ok(TrashMoveOutcome::Restorable(receipt)),
        drive,
        item_size,
        recycle_dir: vol_state.recycle_dir.clone(),
        src_parent: simplified.parent().map(Path::to_path_buf),
    })
}

/// Attempt to recycle `paths` directly into `X:\$Recycle.Bin\<SID>\`.
///
/// Runs sequentially per target volume: concurrently creating `$I` files and
/// renaming `$R` entries into the same `$Recycle.Bin\<SID>` folder from
/// multiple threads triggers ~15x NTFS directory-index lock contention.
///
/// Returns `(outcomes, fallback_indices)` where every `None` slot in `outcomes`
/// is listed in `fallback_indices` to be handled by `IFileOperation`.
pub(super) fn try_fast_recycle(paths: &[PathBuf]) -> (Vec<Option<Outcome>>, Vec<usize>) {
    let mut outcomes: Vec<Option<Outcome>> = (0..paths.len()).map(|_| None).collect();
    let mut fallback: Vec<usize> = Vec::new();
    let mut volume_states: HashMap<char, Option<VolumeRecycleState>> = HashMap::new();
    let mut parent_cache: ParentAttrsCache = HashMap::new();
    let mut notified_rb_dirs: HashSet<PathBuf> = HashSet::new();
    let mut notified_src_parents: HashSet<PathBuf> = HashSet::new();
    let mut recycled_bytes_by_drive: HashMap<char, (u64, PathBuf)> = HashMap::new();
    let base_ticks = current_filetime_ticks();
    // Enable parent-directory listing cache per parent only when at least 4
    // items share that parent, so scattered search-result selections don't
    // scan a huge directory just to stat 1–3 files.
    let mut parent_counts: HashMap<&Path, usize> = HashMap::new();
    for p in paths {
        if let Some(parent) = p.parent() {
            *parent_counts.entry(parent).or_insert(0) += 1;
        }
    }

    for (idx, requested_path) in paths.iter().enumerate() {
        let use_parent_cache = requested_path
            .parent()
            .and_then(|parent| parent_counts.get(parent).copied())
            .is_some_and(|count| count >= 4);
        if let Some(done) = try_recycle_one(
            requested_path,
            &mut volume_states,
            &mut parent_cache,
            use_parent_cache,
            base_ticks,
        ) {
            recycled_bytes_by_drive
                .entry(done.drive)
                .and_modify(|(total, _)| *total = total.saturating_add(done.item_size))
                .or_insert((done.item_size, done.recycle_dir.clone()));
            notified_rb_dirs.insert(done.recycle_dir);
            if let Some(parent) = done.src_parent {
                notified_src_parents.insert(parent);
            }
            outcomes[idx] = Some(done.outcome);
        } else {
            fallback.push(idx);
        }
    }

    for (parent, cached) in parent_cache {
        if let Some(entry) = cached {
            return_parent_attrs(parent, entry);
        }
    }
    for (drive, (added, recycle_dir)) in recycled_bytes_by_drive {
        note_volume_recycled_bytes(drive, added, &recycle_dir);
    }
    for dir in &notified_rb_dirs {
        notify_shell_dir_updated(dir);
    }
    for dir in &notified_src_parents {
        notify_shell_dir_updated(dir);
    }

    (outcomes, fallback)
}

/// A successful read already observes the payload and opens its companion
/// record. Only diagnose missing files separately when that read failed.
fn checked_restore_row(
    parsing_name: &OsStr,
    item_ref: &TrashItemRef,
) -> Option<Result<TrashInventoryItem, TrashRestoreError>> {
    let Some(row) = read_recycle_item_from_disk(parsing_name) else {
        let payload = Path::new(parsing_name);
        let info = companion_i_path(payload)?;
        if (fs::symlink_metadata(payload).is_err() || fs::symlink_metadata(info).is_err())
            && payload.parent().is_some_and(|parent| parent.is_dir())
        {
            return Some(Err(missing_restore_item(item_ref)));
        }
        return None;
    };
    Some(check_receipt(row, item_ref))
}

fn missing_restore_item(item_ref: &TrashItemRef) -> TrashRestoreError {
    TrashRestoreError::MissingOrSpent {
        path: item_ref
            .proof
            .display_original_path()
            .unwrap_or_else(|| item_ref.proof.display_name()),
    }
}

fn check_receipt(
    row: TrashInventoryItem,
    item_ref: &TrashItemRef,
) -> Result<TrashInventoryItem, TrashRestoreError> {
    let proof = TrashIdentityProof::from_native(
        &row.native_name,
        row.original_path.as_deref(),
        row.deleted_at_secs,
        row.raw_deleted_at.clone(),
    );
    if proof.matches(&item_ref.proof) {
        Ok(row)
    } else {
        Err(missing_restore_item(item_ref))
    }
}

/// Keep both verified entries open until the rename and sidecar deletion.
/// Leave other kinds, busy files and unusual records to the normal path.
struct RestorePair {
    payload: File,
    info: File,
    row: TrashInventoryItem,
}

fn lock_restore_pair(r_path: &Path, i_path: &Path) -> Option<RestorePair> {
    let ordinary = |path: &Path| {
        let file = crate::locked_file::open_for_delete(path).ok()?;
        let meta = file.metadata().ok()?;
        (meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
            .then_some(file)
    };
    let payload = ordinary(r_path)?;
    let info = ordinary(i_path)?;
    let row = read_record_from(&info, r_path, TrashItemKind::File)?;
    Some(RestorePair { payload, info, row })
}

/// Fast direct validation of a Windows Recycle Bin item from `$I`/`$R` on disk.
///
/// Returns `Some(result)` when the local `$R`/`$I` pair answered definitively,
/// or `None` to fall back to COM shell enumeration.
pub(super) fn try_fast_validate_restore(
    parsing_name: &OsStr,
    item_ref: &TrashItemRef,
    destination: &TrashRestoreTarget,
) -> Option<Result<PathBuf, TrashRestoreError>> {
    let row = match checked_restore_row(parsing_name, item_ref)? {
        Ok(row) => row,
        Err(error) => return Some(Err(error)),
    };
    let (_, _, target_path) = match resolve_windows_target_path(&row, destination) {
        Ok(resolved) => resolved,
        Err(err) => return Some(Err(err)),
    };
    Some(match fs::symlink_metadata(&target_path) {
        Ok(_) => Err(TrashRestoreError::Collision {
            path: target_path.display().to_string(),
        }),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(target_path),
        Err(err) => Err(TrashRestoreError::Io {
            path: target_path.display().to_string(),
            reason: format!("could not inspect restore destination: {err}"),
        }),
    })
}

/// Fast direct restore of a Windows Recycle Bin item via atomic `MoveFileExW`
/// without COM enumeration. Returns `None` to fall back to `IFileOperation`
/// (e.g., cross-volume restore or UAC elevation needed).
pub(super) fn try_fast_restore(
    parsing_name: &OsStr,
    item_ref: &TrashItemRef,
    destination: &TrashRestoreTarget,
) -> Option<Result<TrashRestoreOutcome, TrashRestoreError>> {
    let r_path = Path::new(parsing_name);
    let i_path = companion_i_path(r_path)?;
    let (checked, pair) = match lock_restore_pair(r_path, &i_path) {
        Some(RestorePair { payload, info, row }) => {
            (check_receipt(row, item_ref), Some((payload, info)))
        }
        None => (checked_restore_row(parsing_name, item_ref)?, None),
    };
    let row = match checked {
        Ok(row) => row,
        Err(error) => return Some(Err(error)),
    };
    let (dest_parent, _, target_path) = match resolve_windows_target_path(&row, destination) {
        Ok(resolved) => resolved,
        Err(err) => return Some(Err(err)),
    };
    let target_display = target_path.display().to_string();

    // Require same drive letter for atomic local rename; cross-volume falls back to shell.
    let src_drive = extract_drive_root(dunce::simplified(r_path))?;
    let abs_dest = std::path::absolute(&target_path).ok()?;
    let dst_drive = extract_drive_root(dunce::simplified(&abs_dest))?;
    if src_drive != dst_drive {
        return None;
    }

    // A successful no-replace rename proves the parent exists. Only walk
    // and possibly recreate parents after a failed attempt.
    let rename = || match &pair {
        Some((payload, _)) => crate::rename_open_handle_no_replace(payload, &target_path),
        None => crate::rename_no_replace(r_path, &target_path),
    };
    // A locked payload cannot move over an occupant. Probe the leaf
    // separately only to classify a failure or before the path fallback.
    let first = pair.as_ref().map(|_| rename());
    if !matches!(first, Some(Ok(()))) {
        match fs::symlink_metadata(&target_path) {
            Ok(_) => {
                return Some(Err(TrashRestoreError::Collision {
                    path: target_display,
                }));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Some(Err(TrashRestoreError::Io {
                    path: target_display,
                    reason: format!("could not inspect restore destination: {err}"),
                }));
            }
        }
    }
    let (recreated_parents, renamed) = match first.unwrap_or_else(rename) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let parents =
                match create_missing_parents_under_existing_ancestor(&dest_parent, &target_display)
                {
                    Ok(parents) => parents,
                    Err(err) => return Some(Err(err)),
                };
            (parents, rename())
        }
        result => (RecreatedParentsGuard::empty(), result),
    };
    match renamed {
        Ok(()) => {
            if let Some((_, info)) = pair {
                let _ = crate::locked_file::delete_open(info);
            } else {
                let _ = fs::remove_file(&i_path);
            }
            if let Some(rb_dir) = r_path.parent() {
                notify_shell_dir_updated(rb_dir);
            }
            notify_shell_dir_updated(&dest_parent);
            Some(Ok(TrashRestoreOutcome {
                restored_path: target_path,
                recreated_parents: recreated_parents.commit(),
            }))
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            Some(Err(TrashRestoreError::Collision {
                path: target_display,
            }))
        }
        // PermissionDenied / CrossesDevices / etc.: drop rolls back recreated parents
        // and caller falls back to `IFileOperation` (with UAC prompt if needed).
        Err(_) => None,
    }
}

fn clear_readonly_if_set(path: &Path) {
    if let Ok(attrs) = crate::fs_no_follow::windows_file_attributes(path) {
        if attrs & FILE_ATTRIBUTE_READONLY != 0 {
            let _ = crate::file_attrs::set_windows_attrs(
                path,
                crate::file_attrs::WindowsAttrsPatch {
                    read_only: Some(false),
                    hidden: None,
                    archive: None,
                },
            );
        }
    }
}

fn fast_remove_tree_no_follow(root: &Path) -> io::Result<()> {
    let mut dirs_pre_order = vec![root.to_path_buf()];
    let mut level = vec![root.to_path_buf()];
    let mut files = Vec::new();

    while !level.is_empty() {
        let mut next_level = Vec::new();
        for dir in level {
            let reader = crate::dir_enum::BulkDirReader::open(&dir)?;
            for entry in reader {
                let entry = entry?;
                let child = dir.join(&*entry.name);
                let is_reparse = entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                let is_dir = entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                if is_dir && !is_reparse {
                    dirs_pre_order.push(child.clone());
                    next_level.push(child);
                } else {
                    files.push((
                        child,
                        is_dir,
                        entry.attributes & FILE_ATTRIBUTE_READONLY != 0,
                    ));
                }
            }
        }
        level = next_level;
    }

    // Delete leaf files/links in parallel across up to 8 workers.
    let workers = files.len().clamp(1, 8);
    let cursor = std::sync::atomic::AtomicUsize::new(0);
    let first_err: std::sync::Mutex<Option<io::Error>> = std::sync::Mutex::new(None);
    let failed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                if failed.load(Ordering::Relaxed) {
                    break;
                }
                let idx = cursor.fetch_add(1, Ordering::Relaxed);
                let Some((ref path, is_dir, is_ro)) = files.get(idx) else {
                    break;
                };
                if *is_ro {
                    clear_readonly_if_set(path);
                }
                let res = if *is_dir {
                    fs::remove_dir(path)
                } else {
                    crate::fs_no_follow::remove_file_fast(path)
                };
                if let Err(err) = res {
                    if err.kind() != io::ErrorKind::NotFound {
                        failed.store(true, Ordering::Relaxed);
                        let mut guard = first_err
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if guard.is_none() {
                            *guard = Some(err);
                        }
                        break;
                    }
                }
            });
        }
    });
    if let Some(err) = first_err
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    {
        return Err(err);
    }

    for dir in dirs_pre_order.into_iter().rev() {
        clear_readonly_if_set(&dir);
        match fs::remove_dir(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Fast direct permanent purge of one verified Recycle Bin item without COM
/// enumeration. Returns `None` to fall back to `IFileOperation`.
fn try_fast_purge_one(
    parsing_name: &OsStr,
    item_ref: &TrashItemRef,
) -> Option<(Result<(), TrashPurgeError>, Option<PathBuf>)> {
    let r_path = Path::new(parsing_name);
    let i_path = companion_i_path(r_path)?;
    let path_display = item_ref
        .proof
        .display_original_path()
        .unwrap_or_else(|| item_ref.proof.display_name());

    if fs::symlink_metadata(r_path).is_err() || fs::symlink_metadata(&i_path).is_err() {
        return r_path.parent().is_some_and(|p| p.is_dir()).then_some((
            Err(TrashPurgeError::MissingOrSpent { path: path_display }),
            None,
        ));
    }
    let row = read_recycle_item_from_disk(parsing_name)?;
    let current_proof = TrashIdentityProof::from_native(
        &row.native_name,
        row.original_path.as_deref(),
        row.deleted_at_secs,
        row.raw_deleted_at.clone(),
    );
    if !current_proof.matches(&item_ref.proof) {
        return Some((
            Err(TrashPurgeError::MissingOrSpent { path: path_display }),
            None,
        ));
    }

    let r_meta = fs::symlink_metadata(r_path).ok()?;
    let r_attrs = r_meta.file_attributes();
    let is_reparse = r_attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let is_dir = r_meta.is_dir();

    if r_attrs & FILE_ATTRIBUTE_READONLY != 0 {
        clear_readonly_if_set(r_path);
    }
    let remove_res = if is_dir && !is_reparse {
        fast_remove_tree_no_follow(r_path)
    } else if is_dir {
        fs::remove_dir(r_path)
    } else {
        crate::fs_no_follow::remove_file_fast(r_path)
    };

    match remove_res {
        Ok(()) => {
            if let Ok(i_meta) = fs::symlink_metadata(&i_path) {
                if i_meta.file_attributes() & FILE_ATTRIBUTE_READONLY != 0 {
                    clear_readonly_if_set(&i_path);
                }
            }
            let _ = crate::fs_no_follow::remove_file_fast(&i_path);
            if let Some(rb_dir) = r_path.parent() {
                if let Some(sz) = row.size_bytes {
                    note_volume_purged_bytes(rb_dir, sz);
                }
            }
            Some((Ok(()), r_path.parent().map(Path::to_path_buf)))
        }
        Err(_) => None,
    }
}

pub(super) fn try_fast_purge_many<F>(
    items: &[TrashItemRef],
    decode: F,
    interrupted: &(dyn Fn() -> bool + Sync),
) -> (Vec<Option<Result<(), TrashPurgeError>>>, Vec<usize>)
where
    F: Fn(&TrashItemKey) -> Option<OsString> + Sync,
{
    let len = items.len();
    if len < 16 {
        let mut outcomes: Vec<Option<Result<(), TrashPurgeError>>> =
            (0..len).map(|_| None).collect();
        let mut fallback = Vec::new();
        let mut notified_dirs: HashSet<PathBuf> = HashSet::new();

        for (idx, item) in items.iter().enumerate() {
            if interrupted() {
                break;
            }
            let Some(parsing_name) = decode(&item.key) else {
                let path_display = item
                    .proof
                    .display_original_path()
                    .unwrap_or_else(|| item.proof.display_name());
                outcomes[idx] = Some(Err(TrashPurgeError::MissingOrSpent { path: path_display }));
                continue;
            };
            if let Some((res, rb_dir)) = try_fast_purge_one(&parsing_name, item) {
                outcomes[idx] = Some(res);
                if let Some(dir) = rb_dir {
                    notified_dirs.insert(dir);
                }
            } else {
                fallback.push(idx);
            }
        }

        for dir in &notified_dirs {
            notify_shell_dir_updated(dir);
        }
        return (outcomes, fallback);
    }

    // All purged items share one `$Recycle.Bin\<SID>` directory per volume;
    // cap at 2 workers to avoid NTFS single-directory B-tree lock contention.
    let workers = len.min(2);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<Result<(), TrashPurgeError>>>> =
        (0..len).map(|_| std::sync::Mutex::new(None)).collect();
    let fallback_shared = std::sync::Mutex::new(Vec::<usize>::new());
    let notified_shared = std::sync::Mutex::new(HashSet::<PathBuf>::new());

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut local_fallback = Vec::new();
                let mut local_notified = HashSet::new();
                loop {
                    if interrupted() {
                        break;
                    }
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(idx) else {
                        break;
                    };
                    let Some(parsing_name) = decode(&item.key) else {
                        let path_display = item
                            .proof
                            .display_original_path()
                            .unwrap_or_else(|| item.proof.display_name());
                        *slots[idx]
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                            Some(Err(TrashPurgeError::MissingOrSpent { path: path_display }));
                        continue;
                    };
                    if let Some((res, rb_dir)) = try_fast_purge_one(&parsing_name, item) {
                        *slots[idx]
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(res);
                        if let Some(dir) = rb_dir {
                            local_notified.insert(dir);
                        }
                    } else {
                        local_fallback.push(idx);
                    }
                }
                if !local_fallback.is_empty() {
                    fallback_shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .extend(local_fallback);
                }
                if !local_notified.is_empty() {
                    notified_shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .extend(local_notified);
                }
            });
        }
    });

    let outcomes = slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        })
        .collect();
    let mut fallback = fallback_shared
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    fallback.sort_unstable();
    let notified = notified_shared
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for dir in &notified {
        notify_shell_dir_updated(dir);
    }

    (outcomes, fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_holds_the_verified_pair_and_recreates_only_missing_parents() {
        let dir = tempfile::tempdir().expect("root");
        let payload = dir.path().join("$R123456.txt");
        let info = dir.path().join("$I123456.txt");
        let parent = dir.path().join("gone");
        let dest = parent.join("file.txt");
        let record = |ticks| encode_dollar_i_v2(dest.as_os_str(), 1, ticks);
        fs::write(&payload, b"x").expect("payload");
        fs::write(&info, record(134_421_860_545_460_000)).expect("record");
        let pair = lock_restore_pair(&payload, &info).expect("pair");
        let item = pair.row.to_ref();
        for path in [&payload, &info] {
            assert!(fs::write(path, b"changed").is_err());
            assert!(fs::remove_file(path).is_err());
        }
        drop(pair);
        let restore = || {
            try_fast_restore(
                payload.as_os_str(),
                &item,
                &TrashRestoreTarget::OriginalPath,
            )
            .expect("local")
        };
        fs::write(&info, record(134_421_860_645_460_000)).expect("new receipt");
        assert!(matches!(
            restore(),
            Err(TrashRestoreError::MissingOrSpent { .. })
        ));
        assert!(!parent.exists());
        fs::write(&info, record(134_421_860_545_460_000)).expect("old receipt");
        let outcome = restore().expect("restore");
        assert_eq!(outcome.recreated_parents, vec![parent]);
        assert_eq!(fs::read(&dest).expect("restored"), b"x");
        assert!(!payload.exists() && !info.exists());

        fs::write(&payload, b"y").expect("new payload");
        fs::write(&info, record(134_421_860_545_460_000)).expect("new record");
        assert!(matches!(
            restore(),
            Err(TrashRestoreError::Collision { .. })
        ));
        assert_eq!(fs::read(&dest).expect("still there"), b"x");
        assert_eq!(fs::read(&payload).expect("unchanged"), b"y");
        assert!(info.exists());
        fs::remove_file(&dest).expect("vacate");
        assert!(restore()
            .expect("second restore")
            .recreated_parents
            .is_empty());
        assert_eq!(fs::read(&dest).expect("second payload"), b"y");
    }

    #[test]
    fn restore_reads_the_pair_and_refuses_a_changed_or_missing_record() {
        let dir = tempfile::tempdir().expect("root");
        let name = dir.path().join("$R123456.txt");
        let info = dir.path().join("$I123456.txt");
        let record = |ticks| encode_dollar_i_v2(OsStr::new(r"S:\gone\file.txt"), 1, ticks);
        fs::write(&name, b"x").expect("payload");
        fs::write(&info, record(134_421_860_545_460_000)).expect("record");
        let row = read_recycle_item_from_disk(name.as_os_str()).expect("row");
        let item = row.to_ref();
        let check = || checked_restore_row(name.as_os_str(), &item).expect("disk result");
        assert_eq!(check().expect("matching receipt"), row);
        fs::write(&info, record(134_421_860_645_460_000)).expect("replace record");
        assert!(matches!(
            check(),
            Err(TrashRestoreError::MissingOrSpent { .. })
        ));
        fs::remove_file(info).expect("remove record");
        assert!(matches!(
            check(),
            Err(TrashRestoreError::MissingOrSpent { .. })
        ));
    }

    #[test]
    fn a_burst_of_changes_sends_few_messages_and_loses_none() {
        let mut waiting = Unannounced::default();
        let (bin, folder) = (Path::new("bin"), Path::new("folder"));
        let start = Instant::now();
        assert_eq!(waiting.add(bin, start), [bin.to_path_buf()].into());
        for ms in 0..499 {
            let now = start + Duration::from_millis(ms);
            assert!(waiting.add(folder, now).is_empty());
            assert!(waiting.add(bin, now).is_empty());
        }
        let both: BTreeSet<_> = [bin.to_path_buf(), folder.to_path_buf()].into();
        let later = start + Duration::from_millis(500);
        assert_eq!(waiting.add(bin, later), both);
        assert!(waiting.add(folder, later).is_empty());
        assert_eq!(waiting.take(later), [folder.to_path_buf()].into());
        assert!(waiting.take(later).is_empty());
    }

    #[test]
    fn a_bin_folder_lists_whole_items_and_counts_unreadable_records() {
        let dir = tempfile::tempdir().expect("tempdir");
        let at = |name: &str| dir.path().join(name);
        // More than one read chunk, so several workers take part.
        for i in 0..600 {
            let original = format!(r"S:\gone\file {i}.txt");
            let record = encode_dollar_i_v2(OsStr::new(&original), i, 134_421_860_545_460_000);
            fs::write(at(&format!("$I{i:06}.txt")), record).expect("record");
            fs::write(at(&format!("$R{i:06}.txt")), b"x").expect("payload");
        }
        let folder = encode_dollar_i_v2(OsStr::new(r"S:\gone\folder"), 9, 134_421_860_545_460_000);
        fs::write(at("$IFOLDER"), &folder).expect("folder record");
        fs::create_dir(at("$RFOLDER")).expect("folder");
        // The most recent deletion, whatever order the folder lists it in.
        File::options()
            .write(true)
            .open(at("$IFOLDER"))
            .and_then(|file| file.set_modified(SystemTime::now() + Duration::from_secs(3600)))
            .expect("newest record");
        fs::write(at("$IORPHAN"), &folder).expect("record without an item");
        fs::write(at("$IBROKEN"), b"short").expect("unreadable record");
        fs::write(at("$RBROKEN"), b"x").expect("its payload");
        fs::write(at("$RALONE"), b"x").expect("payload without a record");
        fs::write(at("desktop.ini"), b"x").expect("desktop.ini");

        let dirs = [dir.path().to_path_buf(), at("not there")];
        let mut rows = Vec::new();
        let mut newest_leads = false;
        let listing = list_recycle_dirs(&dirs, &AtomicBool::new(false), &mut |batch| {
            newest_leads |= batch[0].kind == TrashItemKind::Directory;
            rows.extend(batch);
        })
        .expect("listed");
        assert!(newest_leads, "the newest deletion is read first");
        assert!(!listing.cancelled);
        assert_eq!(listing.malformed, 2, "broken record and missing record");
        assert_eq!(rows.len(), 601);
        let keys: HashSet<_> = rows.iter().map(|row| row.key.clone()).collect();
        assert_eq!(keys.len(), 601, "each item once");
        for row in &rows {
            let name = super::super::decode_windows_key(&row.key).expect("key");
            assert_eq!(read_recycle_item_from_disk(&name).as_ref(), Some(row));
        }
        let folders = rows.iter().filter(|r| r.kind == TrashItemKind::Directory);
        assert_eq!(folders.count(), 1);

        let stopped = list_recycle_dirs(&dirs, &AtomicBool::new(true), &mut |_| {});
        assert!(stopped.expect("listed").cancelled);
    }

    #[test]
    fn dollar_i_v2_round_trips_ascii_and_unicode_paths() {
        let ticks = 134_421_860_545_460_000_u64;
        for (raw_path, size) in [
            (r"S:\Projects\quickthorn\file.txt", 12_u64),
            (r"C:\Users\Irena\ŽžČčŠš\日本語\report.pdf", 987_654_321_u64),
            (r"D:\folder_no_ext", 0_u64),
        ] {
            let encoded = encode_dollar_i_v2(OsStr::new(raw_path), size, ticks);
            let parsed = parse_dollar_i_bytes(&encoded).expect("valid v2 $I");
            assert_eq!(parsed.original_path, PathBuf::from(raw_path));
            assert_eq!(parsed.size_bytes, size);
            assert_eq!(
                parsed.raw_deleted_at.as_deref(),
                Some("ft:134421860540000000")
            );
            assert!(parsed.deleted_at_secs.is_some());
            assert_eq!(
                parsed.native_name,
                Path::new(raw_path).file_name().expect("file name")
            );
        }
    }

    #[test]
    fn dollar_i_v1_legacy_format_parses_correctly() {
        let ticks = 133_000_000_000_000_000_u64;
        let mut buf = vec![0u8; DOLLAR_I_V1_MIN_LEN];
        buf[0..8].copy_from_slice(&DOLLAR_I_VERSION_1.to_le_bytes());
        buf[8..16].copy_from_slice(&4096_u64.to_le_bytes());
        buf[16..24].copy_from_slice(&ticks.to_le_bytes());
        let path_w: Vec<u16> = r"C:\legacy\old.bin".encode_utf16().collect();
        for (i, u) in path_w.iter().enumerate() {
            buf[24 + i * 2..24 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        let parsed = parse_dollar_i_bytes(&buf).expect("valid v1 $I");
        assert_eq!(parsed.original_path, PathBuf::from(r"C:\legacy\old.bin"));
        assert_eq!(parsed.native_name, OsString::from("old.bin"));
        assert_eq!(parsed.size_bytes, 4096);
    }

    #[test]
    fn companion_i_path_maps_dollar_r_to_dollar_i_only() {
        assert_eq!(
            companion_i_path(Path::new(r"S:\$Recycle.Bin\S-1-5-21\$RABC123.txt")),
            Some(PathBuf::from(r"S:\$Recycle.Bin\S-1-5-21\$IABC123.txt"))
        );
        assert_eq!(
            companion_i_path(Path::new(r"S:\$Recycle.Bin\S-1-5-21\$RXYZ999")),
            Some(PathBuf::from(r"S:\$Recycle.Bin\S-1-5-21\$IXYZ999"))
        );
        assert_eq!(
            companion_i_path(Path::new(r"S:\$Recycle.Bin\S-1-5-21\other.txt")),
            None
        );
    }

    #[test]
    fn recycle_extension_preserves_normal_extensions_and_bounds_long_ones() {
        assert_eq!(
            recycle_extension(OsStr::new("file.txt")),
            OsString::from(".txt")
        );
        assert_eq!(
            recycle_extension(OsStr::new("archive.tar.gz")),
            OsString::from(".gz")
        );
        assert_eq!(recycle_extension(OsStr::new("noext")), OsString::new());
        assert_eq!(
            recycle_extension(OsStr::new("a.thisextensioniswaytoolongfortrash")),
            OsString::new()
        );
    }

    #[test]
    fn provisional_quota_gate_allows_small_items_and_checks_large_ones() {
        let cap_50_gib = 50_u64 * 1024 * 1024 * 1024;
        assert!(!needs_exact_quota_check(4096, cap_50_gib));
        assert!(!needs_exact_quota_check(10 * 1024 * 1024, cap_50_gib));
        assert!(needs_exact_quota_check(
            PROVISIONAL_ITEM_MAX_BYTES + 1,
            cap_50_gib
        ));

        // On a tiny 16 MiB Recycle Bin cap, even a 2 MiB file triggers exact check (> cap/16).
        let cap_16_mib = 16_u64 * 1024 * 1024;
        assert!(!needs_exact_quota_check(512 * 1024, cap_16_mib));
        assert!(needs_exact_quota_check(2 * 1024 * 1024, cap_16_mib));
    }
}
