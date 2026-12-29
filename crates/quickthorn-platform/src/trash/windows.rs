//! Windows Recycle Bin integration via the Windows Shell (`IFileOperation` and
//! `FOLDERID_RecycleBinFolder`).
//!
//! Windows owns the consent dialog and elevates only the requested shell operation
//! (ADR-0160). All COM/shell calls execute on a scoped STA worker thread.

use std::collections::HashMap;
use std::ffi::{c_void, OsStr, OsString};
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Mutex;

use windows::core::{
    implement, ComObject, Error, Interface, Ref, Result, GUID, HRESULT, HSTRING, PCWSTR, PWSTR,
};
use windows::Win32::Foundation::{
    ERROR_CANCELLED, E_ABORT, E_FAIL, E_INVALIDARG, FILETIME, PROPERTYKEY, S_OK,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_LINK};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_RecycleBinFolder, FileOperation, IEnumShellItems, IFileOperation,
    IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem, IShellItem2,
    SHCreateItemFromParsingName, SHGetKnownFolderItem, COPYENGINE_E_ALREADY_EXISTS_FOLDER,
    COPYENGINE_E_ALREADY_EXISTS_NORMAL, COPYENGINE_E_ALREADY_EXISTS_READONLY,
    COPYENGINE_E_ALREADY_EXISTS_SYSTEM, COPYENGINE_E_DIR_NOT_EMPTY, COPYENGINE_E_USER_CANCELLED,
    COPYENGINE_S_DONT_PROCESS_CHILDREN, COPYENGINE_S_USER_IGNORED, FILEOPERATION_FLAGS,
    FOFX_RECYCLEONDELETE, FOFX_SHOWELEVATIONPROMPT, FOF_ALLOWUNDO, FOF_NOCONFIRMMKDIR,
    FOF_NOERRORUI, FOF_NO_CONNECTED_ELEMENTS, FOF_NO_UI, FOF_SILENT, KF_FLAG_DEFAULT,
    SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEEDITING,
    TSF_DELETE_RECYCLE_IF_POSSIBLE, TSF_OVERWRITE_EXIST, TSF_RENAME_EXIST,
};

use super::inventory::{
    TrashEnumerateOptions, TrashEnumerationOutcome, TrashIdentityProof, TrashInventoryItem,
    TrashItemKey, TrashItemKind, TrashItemRef, TrashRestoreOutcome, TrashRestoreTarget,
    TrashSourceState, TrashSourceStatus,
};
use super::linux::{hex_decode, hex_encode};
use super::restore::{
    create_missing_parents_under_existing_ancestor, TrashPurgeError, TrashReceipt,
    TrashRestoreError, WindowsTrashReceipt,
};
use super::{TrashError, TrashMoveOutcome, WINDOWS_TRASH_UNDO_UNAVAILABLE};

#[path = "windows_fast.rs"]
mod fast;

const FLAGS: FILEOPERATION_FLAGS = FILEOPERATION_FLAGS(
    FOF_NO_UI.0
        | FOF_NO_CONNECTED_ELEMENTS.0
        | FOF_ALLOWUNDO.0
        | FOFX_RECYCLEONDELETE.0
        | FOFX_SHOWELEVATIONPROMPT.0,
);

/// Restore flags: no shell progress/error dialogs, consent elevation enabled
/// (ADR-0160), and crucially NO `FOF_NOCONFIRMATION` (which is inside `FOF_NO_UI`
/// and would tell the shell `TSF_OVERWRITE_EXIST`). Overwrite/merge is also
/// explicitly vetoed in `RestoreSink::PreMoveItem` + pre-move recheck.
const RESTORE_FLAGS: FILEOPERATION_FLAGS = FILEOPERATION_FLAGS(
    FOF_SILENT.0
        | FOF_NOERRORUI.0
        | FOF_NOCONFIRMMKDIR.0
        | FOF_NO_CONNECTED_ELEMENTS.0
        | FOFX_SHOWELEVATIONPROMPT.0,
);

/// Permanent purge flags: no shell UI, consent elevation enabled, and crucially
/// NO `FOF_ALLOWUNDO` and NO `FOFX_RECYCLEONDELETE`.
const PURGE_FLAGS: FILEOPERATION_FLAGS =
    FILEOPERATION_FLAGS(FOF_NO_UI.0 | FOF_NO_CONNECTED_ELEMENTS.0 | FOFX_SHOWELEVATIONPROMPT.0);

const RECYCLE_SOURCE_ID: &str = "windows-recycle-bin";
const RECYCLE_SOURCE_LABEL: &str = "Recycle Bin";
const ENUM_BATCH_SIZE: usize = 64;

/// 100 ns ticks between 1601-01-01 (FILETIME) and 1970-01-01 (Unix epoch).
const FILETIME_UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
const FILETIME_TICKS_PER_SECOND: i64 = 10_000_000;

/// Canonical Win32 Shell `PROPERTYKEY` constants (`propkey.h`).
const PKEY_RECYCLE_DELETED_FROM: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9b174b33_40ff_11d2_a27e_00c04fc30871),
    pid: 2,
};
const PKEY_RECYCLE_DATE_DELETED: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9b174b33_40ff_11d2_a27e_00c04fc30871),
    pid: 3,
};
const PKEY_SIZE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac),
    pid: 12,
};
const PKEY_FILE_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x41cf5ae0_f75a_4806_bd87_59c7d9248eb9),
    pid: 100,
};

type Outcome = std::result::Result<TrashMoveOutcome, TrashError>;

struct CoTaskPwstr(PWSTR);

impl CoTaskPwstr {
    fn to_os_string(&self) -> OsString {
        if self.0.is_null() {
            return OsString::new();
        }
        // SAFETY: `self.0` is a valid NUL-terminated UTF-16 buffer allocated by COM.
        let slice = unsafe { self.0.as_wide() };
        OsString::from_wide(slice)
    }
}

impl Drop for CoTaskPwstr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by a shell call using CoTaskMemAlloc.
            unsafe { CoTaskMemFree(Some(self.0 .0 as *const c_void)) };
        }
    }
}

pub(super) fn filetime_to_unix_secs(ft: FILETIME) -> Option<i64> {
    let ticks = filetime_ticks(ft);
    if ticks == 0 {
        return None;
    }
    let ticks_i64 = i64::try_from(ticks).ok()?;
    let delta = ticks_i64.checked_sub(FILETIME_UNIX_EPOCH_TICKS)?;
    Some(delta.div_euclid(FILETIME_TICKS_PER_SECOND))
}

fn filetime_ticks(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// Lossless v1 opaque key for a Windows Recycle Bin item's parsing name (`$R…`).
pub(super) fn encode_windows_key(parsing_name: &OsStr) -> TrashItemKey {
    let units: Vec<u16> = parsing_name.encode_wide().collect();
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for u in units {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    TrashItemKey::v1("win", &hex_encode(&bytes))
}

pub(super) fn decode_windows_key(key: &TrashItemKey) -> Option<OsString> {
    let (backend, payload) = key.parse_v1()?;
    if backend != "win" {
        return None;
    }
    let bytes = hex_decode(payload)?;
    if bytes.is_empty() || bytes.len() % 2 != 0 {
        return None;
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.as_chunks::<2>().0 {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Some(OsString::from_wide(&units))
}

fn compose_original_path_os(deleted_from: Option<&OsStr>, native_name: &OsStr) -> Option<PathBuf> {
    let parent = deleted_from?;
    if parent.is_empty() || native_name.is_empty() {
        return None;
    }
    Some(PathBuf::from(parent).join(native_name))
}

fn normalized_windows_key(path: &Path) -> String {
    let simplified = dunce::simplified(path);
    simplified
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

pub(super) fn same_windows_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let abs_a = std::path::absolute(a).unwrap_or_else(|_| a.to_path_buf());
    let abs_b = std::path::absolute(b).unwrap_or_else(|_| b.to_path_buf());
    dunce::simplified(&abs_a) == dunce::simplified(&abs_b)
        || normalized_windows_key(&abs_a) == normalized_windows_key(&abs_b)
}

fn parsing_names_equal(a: &OsStr, b: &OsStr) -> bool {
    a == b || same_windows_path(Path::new(a), Path::new(b))
}

fn receipt_to_item_ref(receipt: &WindowsTrashReceipt) -> TrashItemRef {
    TrashItemRef {
        key: encode_windows_key(&receipt.parsing_name),
        proof: TrashIdentityProof::from_native(
            &receipt.native_name,
            Some(&receipt.recycle_original_path),
            receipt.deleted_at_secs,
            receipt.raw_deleted_at.clone(),
        ),
    }
}

pub(super) fn validate_restore_windows_receipt(
    receipt: &WindowsTrashReceipt,
    _original_path: &Path,
) -> std::result::Result<PathBuf, TrashRestoreError> {
    let item_ref = receipt_to_item_ref(receipt);
    validate_restore_windows(&item_ref, &TrashRestoreTarget::OriginalPath)
}

pub(super) fn restore_windows_receipt(
    receipt: &WindowsTrashReceipt,
    _original_path: &Path,
) -> std::result::Result<TrashRestoreOutcome, TrashRestoreError> {
    let item_ref = receipt_to_item_ref(receipt);
    restore_windows(&item_ref, &TrashRestoreTarget::OriginalPath)
}

struct RecycleRequest {
    paths: Vec<PathBuf>,
    reply: std::sync::mpsc::Sender<Result<Vec<Outcome>>>,
}

fn sta_recycle_sender() -> std::result::Result<std::sync::mpsc::Sender<RecycleRequest>, String> {
    static WORKER: std::sync::OnceLock<
        std::result::Result<std::sync::mpsc::Sender<RecycleRequest>, String>,
    > = std::sync::OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<RecycleRequest>();
            let (ready_tx, ready_rx) =
                std::sync::mpsc::sync_channel::<std::result::Result<(), String>>(1);
            std::thread::Builder::new()
                .name("quickthorn-recycle-sta".into())
                .spawn(move || {
                    let apartment = match init_sta() {
                        Ok(apartment) => {
                            let _ = ready_tx.send(Ok(()));
                            apartment
                        }
                        Err(err) => {
                            let _ = ready_tx.send(Err(err.to_string()));
                            return;
                        }
                    };
                    while let Ok(request) = rx.recv() {
                        let outcome = recycle_on_sta(&request.paths);
                        let _ = request.reply.send(outcome);
                    }
                    drop(apartment);
                })
                .map_err(|e| e.to_string())?;
            ready_rx
                .recv()
                .map_err(|_| "Windows Recycle Bin worker stopped".to_string())??;
            Ok(tx)
        })
        .clone()
}

pub(super) fn announce_changes() {
    fast::announce_changes();
}

pub(super) fn recycle(paths: &[PathBuf]) -> Vec<Outcome> {
    if paths.is_empty() {
        return Vec::new();
    }
    let (mut outcomes, fallback_indices) = fast::try_fast_recycle(paths);
    if !fallback_indices.is_empty() {
        let fallback_paths: Vec<PathBuf> = fallback_indices
            .iter()
            .map(|&idx| paths[idx].clone())
            .collect();
        let shell_outcomes = recycle_via_shell_sta(&fallback_paths);
        for (idx, outcome) in fallback_indices.into_iter().zip(shell_outcomes) {
            outcomes[idx] = Some(outcome);
        }
    }
    outcomes
        .into_iter()
        .zip(paths)
        .map(|(outcome, path)| {
            outcome
                .unwrap_or_else(|| Err(refused(path, "Windows returned no recycle outcome".into())))
        })
        .collect()
}

fn recycle_via_shell_sta(paths: &[PathBuf]) -> Vec<Outcome> {
    // Shell operations require an STA, even if the caller already belongs to an MTA.
    // Reuse one persistent STA worker across groups instead of creating a new
    // thread and COM apartment per batch.
    let result = (|| -> std::result::Result<Vec<Outcome>, String> {
        let sender = sta_recycle_sender()?;
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        sender
            .send(RecycleRequest {
                paths: paths.to_vec(),
                reply: reply_tx,
            })
            .map_err(|_| "Windows Recycle Bin worker stopped".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "Windows Recycle Bin worker stopped".to_string())?
            .map_err(|e| e.to_string())
    })();
    result.unwrap_or_else(|reason| {
        paths
            .iter()
            .map(|p| Err(refused(p, reason.clone())))
            .collect()
    })
}

pub(super) fn enumerate_windows(
    _options: &TrashEnumerateOptions,
    cancel: &AtomicBool,
    on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
) -> std::result::Result<TrashEnumerationOutcome, TrashError> {
    if let Some(listing) = fast::list_recycle_bin(cancel, on_batch) {
        return Ok(recycle_outcome(listing.malformed, listing.cancelled, None));
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<TrashInventoryItem>>(4);
    let worker_res = std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("quickthorn-recycle-enum".into())
            .spawn_scoped(scope, move || {
                let res = enumerate_in_apartment(cancel, &tx);
                drop(tx);
                res
            })
            .map_err(|e| e.to_string())?;
        for batch in rx {
            on_batch(batch);
        }
        handle
            .join()
            .map_err(|_| "Windows Recycle Bin enumeration worker stopped".to_string())?
            .map_err(|e| e.to_string())
    });
    match worker_res {
        Ok(outcome) => Ok(outcome),
        Err(reason) => Err(TrashError::Io {
            path: RECYCLE_SOURCE_LABEL.to_string(),
            reason,
        }),
    }
}

pub(super) fn validate_restore_windows(
    item: &TrashItemRef,
    destination: &TrashRestoreTarget,
) -> std::result::Result<PathBuf, TrashRestoreError> {
    let path_display = item
        .proof
        .display_original_path()
        .unwrap_or_else(|| item.proof.display_name());
    let Some(parsing_name) = decode_windows_key(&item.key) else {
        return Err(TrashRestoreError::MissingOrSpent { path: path_display });
    };
    if let Some(fast_result) = fast::try_fast_validate_restore(&parsing_name, item, destination) {
        return fast_result;
    }
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("quickthorn-recycle-validate".into())
            .spawn_scoped(scope, || {
                validate_restore_in_apartment(&parsing_name, item, destination)
            })
            .map_err(|e| TrashRestoreError::Io {
                path: path_display.clone(),
                reason: e.to_string(),
            })?
            .join()
            .map_err(|_| TrashRestoreError::Io {
                path: path_display.clone(),
                reason: "Windows Recycle Bin validation worker stopped".to_string(),
            })?
    });
    result
}

pub(super) fn restore_windows(
    item: &TrashItemRef,
    destination: &TrashRestoreTarget,
) -> std::result::Result<TrashRestoreOutcome, TrashRestoreError> {
    let path_display = item
        .proof
        .display_original_path()
        .unwrap_or_else(|| item.proof.display_name());
    let Some(parsing_name) = decode_windows_key(&item.key) else {
        return Err(TrashRestoreError::MissingOrSpent { path: path_display });
    };
    if let Some(fast_result) = fast::try_fast_restore(&parsing_name, item, destination) {
        return fast_result;
    }
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("quickthorn-recycle-restore".into())
            .spawn_scoped(scope, || {
                restore_in_apartment(&parsing_name, item, destination)
            })
            .map_err(|e| TrashRestoreError::Io {
                path: path_display.clone(),
                reason: e.to_string(),
            })?
            .join()
            .map_err(|_| TrashRestoreError::Io {
                path: path_display.clone(),
                reason: "Windows Recycle Bin restore worker stopped".to_string(),
            })?
    });
    result
}

pub(super) fn purge_windows(item: &TrashItemRef) -> std::result::Result<(), TrashPurgeError> {
    purge_many_windows(std::slice::from_ref(item), &|| false)
        .pop()
        .flatten()
        .unwrap_or_else(|| {
            Err(TrashPurgeError::Io {
                path: item.proof.display_name(),
                reason: "Windows Recycle Bin purge returned no outcome".to_string(),
            })
        })
}

pub(super) fn purge_many_windows(
    items: &[TrashItemRef],
    interrupted: &(dyn Fn() -> bool + Sync),
) -> Vec<Option<std::result::Result<(), TrashPurgeError>>> {
    if items.is_empty() {
        return Vec::new();
    }
    let (mut outcomes, fallback_indices) =
        fast::try_fast_purge_many(items, decode_windows_key, interrupted);
    for idx in fallback_indices {
        if interrupted() {
            break;
        }
        outcomes[idx] = Some(purge_via_shell(&items[idx]));
    }
    outcomes
}

fn purge_via_shell(item: &TrashItemRef) -> std::result::Result<(), TrashPurgeError> {
    let path_display = item
        .proof
        .display_original_path()
        .unwrap_or_else(|| item.proof.display_name());
    let Some(parsing_name) = decode_windows_key(&item.key) else {
        return Err(TrashPurgeError::MissingOrSpent { path: path_display });
    };
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("quickthorn-recycle-purge".into())
            .spawn_scoped(scope, || purge_in_apartment(&parsing_name, item))
            .map_err(|e| TrashPurgeError::Io {
                path: path_display.clone(),
                reason: e.to_string(),
            })?
            .join()
            .map_err(|_| TrashPurgeError::Io {
                path: path_display.clone(),
                reason: "Windows Recycle Bin purge worker stopped".to_string(),
            })?
    });
    result
}

fn refused(path: &Path, reason: String) -> TrashError {
    TrashError::Refused {
        path: crate::native_names::display_path_text(&path.to_string_lossy()).into_owned(),
        reason,
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances successful initialization on this worker thread.
        unsafe { CoUninitialize() };
    }
}

fn init_sta() -> Result<Apartment> {
    // SAFETY: COM pointers stay on this thread and drop before the apartment.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    Ok(Apartment)
}

fn open_recycle_bin_enum() -> Result<IEnumShellItems> {
    let bin: IShellItem =
        unsafe { SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)? };
    unsafe { bin.BindToHandler(None, &BHID_EnumItems) }
}

/// Rows for one shell batch. Each `$I` record holds everything the shell would
/// report, so they are read in parallel; asking the shell for five properties
/// per item took over a minute on a 66,000-item bin. An item whose record
/// cannot be read is still asked of the shell.
fn read_recycle_batch(items: &[IShellItem]) -> Vec<Option<TrashInventoryItem>> {
    let names: Vec<Option<OsString>> = items
        .iter()
        .map(|item| {
            unsafe { item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }
                .ok()
                .map(|raw| CoTaskPwstr(raw).to_os_string())
        })
        .collect();
    let from_disk = |names: &[Option<OsString>]| -> Vec<Option<TrashInventoryItem>> {
        names
            .iter()
            .map(|name| fast::read_recycle_item_from_disk(name.as_deref()?))
            .collect()
    };
    let rows: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = names
            .chunks(ENUM_BATCH_SIZE / 8)
            .map(|chunk| (chunk.len(), scope.spawn(|| from_disk(chunk))))
            .collect();
        workers
            .into_iter()
            .flat_map(|(len, worker)| worker.join().unwrap_or_else(|_| vec![None; len]))
            .collect()
    });
    rows.into_iter()
        .zip(items)
        .map(|(row, item)| row.or_else(|| read_recycle_shell_item(item).map(|(_, row)| row)))
        .collect()
}

fn read_recycle_shell_item(item: &IShellItem) -> Option<(OsString, TrashInventoryItem)> {
    let parsing_raw = unsafe { item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }.ok()?;
    let parsing_name = CoTaskPwstr(parsing_raw).to_os_string();
    if parsing_name.is_empty() {
        return None;
    }

    let item2 = item.cast::<IShellItem2>().ok();

    let native_name = item2
        .as_ref()
        .and_then(|i2| unsafe { i2.GetString(&PKEY_FILE_NAME) }.ok())
        .map(|p| CoTaskPwstr(p).to_os_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            unsafe { item.GetDisplayName(SIGDN_PARENTRELATIVEEDITING) }
                .ok()
                .map(|p| CoTaskPwstr(p).to_os_string())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }
                .ok()
                .map(|p| CoTaskPwstr(p).to_os_string())
        })
        .unwrap_or_default();

    let deleted_from = item2
        .as_ref()
        .and_then(|i2| unsafe { i2.GetString(&PKEY_RECYCLE_DELETED_FROM) }.ok())
        .map(|p| CoTaskPwstr(p).to_os_string());
    let original_path = compose_original_path_os(deleted_from.as_deref(), &native_name);

    let (deleted_at_secs, raw_deleted_at) = item2
        .as_ref()
        .and_then(|i2| unsafe { i2.GetFileTime(&PKEY_RECYCLE_DATE_DELETED) }.ok())
        .map(|ft| {
            let ticks = filetime_ticks(ft);
            let raw = (ticks != 0).then(|| format!("ft:{ticks}"));
            (filetime_to_unix_secs(ft), raw)
        })
        .unwrap_or((None, None));

    let size_bytes = item2
        .as_ref()
        .and_then(|i2| unsafe { i2.GetUInt64(&PKEY_SIZE) }.ok());

    let attrs = unsafe { item.GetAttributes(SFGAO_FOLDER | SFGAO_LINK) }.unwrap_or_default();
    let kind = if attrs.0 & SFGAO_LINK.0 != 0 {
        TrashItemKind::Symlink
    } else if attrs.0 & SFGAO_FOLDER.0 != 0 {
        TrashItemKind::Directory
    } else {
        TrashItemKind::File
    };

    let key = encode_windows_key(&parsing_name);
    let row = TrashInventoryItem {
        key,
        native_name,
        original_path,
        deleted_at_secs,
        raw_deleted_at,
        size_bytes,
        kind,
        source_id: RECYCLE_SOURCE_ID.to_string(),
        source_label: RECYCLE_SOURCE_LABEL.to_string(),
    };
    Some((parsing_name, row))
}

fn enumerate_in_apartment(
    cancel: &AtomicBool,
    tx: &std::sync::mpsc::SyncSender<Vec<TrashInventoryItem>>,
) -> Result<TrashEnumerationOutcome> {
    let _apartment = init_sta()?;
    if cancel.load(Ordering::Relaxed) {
        let detail = Some("enumeration cancelled".to_string());
        return Ok(recycle_outcome(0, true, detail));
    }

    let enum_items = open_recycle_bin_enum()?;
    let mut malformed_count = 0_u64;
    let mut cancelled = false;

    loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let mut raw_items: [Option<IShellItem>; ENUM_BATCH_SIZE] = std::array::from_fn(|_| None);
        let mut fetched: u32 = 0;
        let next_res = unsafe { enum_items.Next(&mut raw_items, Some(&mut fetched)) };
        if let Err(err) = next_res {
            if fetched == 0 {
                return Err(err);
            }
        }
        if fetched == 0 {
            break;
        }
        let shell_items: Vec<IShellItem> = raw_items
            .into_iter()
            .take(fetched as usize)
            .flatten()
            .collect();
        let rows = read_recycle_batch(&shell_items);
        let batch: Vec<TrashInventoryItem> = rows.into_iter().flatten().collect();
        malformed_count += (shell_items.len() - batch.len()) as u64;
        if !batch.is_empty() && tx.send(batch).is_err() {
            cancelled = true;
            break;
        }
    }

    Ok(recycle_outcome(malformed_count, cancelled, None))
}

fn recycle_outcome(
    malformed_count: u64,
    cancelled: bool,
    detail: Option<String>,
) -> TrashEnumerationOutcome {
    TrashEnumerationOutcome::Supported {
        sources: vec![TrashSourceStatus {
            id: RECYCLE_SOURCE_ID.to_string(),
            label: RECYCLE_SOURCE_LABEL.to_string(),
            state: if cancelled {
                TrashSourceState::Partial
            } else {
                TrashSourceState::Complete
            },
            detail,
            orphan_info_count: 0,
            malformed_count,
        }],
        cancelled,
    }
}

fn find_recycle_shell_item_by_parsing_name(
    target_parsing_name: &OsStr,
) -> Result<Option<(IShellItem, TrashInventoryItem)>> {
    let enum_items = open_recycle_bin_enum()?;

    loop {
        let mut raw_items: [Option<IShellItem>; ENUM_BATCH_SIZE] = std::array::from_fn(|_| None);
        let mut fetched: u32 = 0;
        let next_res = unsafe { enum_items.Next(&mut raw_items, Some(&mut fetched)) };
        if let Err(err) = next_res {
            if fetched == 0 {
                return Err(err);
            }
        }
        if fetched == 0 {
            break;
        }
        for shell_item in raw_items.into_iter().take(fetched as usize).flatten() {
            if let Some((parsing_name, row)) = read_recycle_shell_item(&shell_item) {
                if parsing_names_equal(&parsing_name, target_parsing_name) {
                    return Ok(Some((shell_item, row)));
                }
            }
        }
    }
    Ok(None)
}

fn find_recycle_shell_items_by_parsing_names(
    wanted_keys: &[String],
) -> Result<HashMap<String, (OsString, TrashInventoryItem)>> {
    let mut found = HashMap::new();
    if wanted_keys.is_empty() {
        return Ok(found);
    }
    let remaining = wanted_keys.len();
    let enum_items = open_recycle_bin_enum()?;

    loop {
        let mut raw_items: [Option<IShellItem>; ENUM_BATCH_SIZE] = std::array::from_fn(|_| None);
        let mut fetched: u32 = 0;
        let next_res = unsafe { enum_items.Next(&mut raw_items, Some(&mut fetched)) };
        if let Err(err) = next_res {
            if fetched == 0 {
                return Err(err);
            }
        }
        if fetched == 0 {
            break;
        }
        for shell_item in raw_items.into_iter().take(fetched as usize).flatten() {
            if let Some((parsing_name, row)) = read_recycle_shell_item(&shell_item) {
                let norm = normalized_windows_key(Path::new(&parsing_name));
                if wanted_keys.iter().any(|k| k == &norm) {
                    found.entry(norm).or_insert((parsing_name, row));
                    if found.len() >= remaining {
                        return Ok(found);
                    }
                }
            }
        }
    }
    Ok(found)
}

fn resolve_windows_target_path(
    row: &TrashInventoryItem,
    destination: &TrashRestoreTarget,
) -> std::result::Result<(PathBuf, OsString, PathBuf), TrashRestoreError> {
    match destination {
        TrashRestoreTarget::OriginalPath => {
            let orig = row.original_path.clone().ok_or_else(|| {
                TrashRestoreError::OriginalVolumeUnavailable {
                    path: row.display_name(),
                    reason: "item has no recorded original location".to_string(),
                }
            })?;
            let parent = orig.parent().map(Path::to_path_buf).ok_or_else(|| {
                TrashRestoreError::OriginalVolumeUnavailable {
                    path: orig.display().to_string(),
                    reason: "original path has no parent directory".to_string(),
                }
            })?;
            let name = orig
                .file_name()
                .map(OsString::from)
                .unwrap_or_else(|| row.native_name.clone());
            Ok((parent, name, orig))
        }
        TrashRestoreTarget::Folder { dir, file_name } => {
            let name = file_name.clone().unwrap_or_else(|| row.native_name.clone());
            let target = dir.join(&name);
            Ok((dir.clone(), name, target))
        }
    }
}

fn validate_restore_in_apartment(
    parsing_name: &OsStr,
    item_ref: &TrashItemRef,
    destination: &TrashRestoreTarget,
) -> std::result::Result<PathBuf, TrashRestoreError> {
    let path_display = item_ref
        .proof
        .display_original_path()
        .unwrap_or_else(|| item_ref.proof.display_name());
    let _apartment = init_sta().map_err(|e| TrashRestoreError::Io {
        path: path_display.clone(),
        reason: e.to_string(),
    })?;
    let found = find_recycle_shell_item_by_parsing_name(parsing_name).map_err(|e| {
        TrashRestoreError::Io {
            path: path_display.clone(),
            reason: e.to_string(),
        }
    })?;
    let Some((_, row)) = found else {
        return Err(TrashRestoreError::MissingOrSpent { path: path_display });
    };
    let current_proof = TrashIdentityProof::from_native(
        &row.native_name,
        row.original_path.as_deref(),
        row.deleted_at_secs,
        row.raw_deleted_at.clone(),
    );
    if !current_proof.matches(&item_ref.proof) {
        return Err(TrashRestoreError::MissingOrSpent { path: path_display });
    }
    let (_, _, target_path) = resolve_windows_target_path(&row, destination)?;
    match fs::symlink_metadata(&target_path) {
        Ok(_) => Err(TrashRestoreError::Collision {
            path: target_path.display().to_string(),
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(target_path),
        Err(err) => Err(TrashRestoreError::Io {
            path: target_path.display().to_string(),
            reason: format!("could not inspect restore destination: {err}"),
        }),
    }
}

fn restore_in_apartment(
    parsing_name: &OsStr,
    item_ref: &TrashItemRef,
    destination: &TrashRestoreTarget,
) -> std::result::Result<TrashRestoreOutcome, TrashRestoreError> {
    let path_display = item_ref
        .proof
        .display_original_path()
        .unwrap_or_else(|| item_ref.proof.display_name());
    let _apartment = init_sta().map_err(|e| TrashRestoreError::Io {
        path: path_display.clone(),
        reason: e.to_string(),
    })?;

    let found = find_recycle_shell_item_by_parsing_name(parsing_name).map_err(|e| {
        TrashRestoreError::Io {
            path: path_display.clone(),
            reason: e.to_string(),
        }
    })?;
    let Some((shell_item, row)) = found else {
        return Err(TrashRestoreError::MissingOrSpent { path: path_display });
    };
    let current_proof = TrashIdentityProof::from_native(
        &row.native_name,
        row.original_path.as_deref(),
        row.deleted_at_secs,
        row.raw_deleted_at.clone(),
    );
    if !current_proof.matches(&item_ref.proof) {
        return Err(TrashRestoreError::MissingOrSpent { path: path_display });
    }

    let (dest_parent, dest_name, target_path) = resolve_windows_target_path(&row, destination)?;
    let target_display = target_path.display().to_string();

    // Check destination occupancy before creating parents or starting COM move.
    match fs::symlink_metadata(&target_path) {
        Ok(_) => {
            return Err(TrashRestoreError::Collision {
                path: target_display,
            })
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(TrashRestoreError::Io {
                path: target_display,
                reason: format!("could not inspect restore destination: {err}"),
            });
        }
    }

    let recreated_parents =
        create_missing_parents_under_existing_ancestor(&dest_parent, &target_display)?;

    let full_parent = std::path::absolute(&dest_parent).map_err(|e| TrashRestoreError::Io {
        path: target_display.clone(),
        reason: e.to_string(),
    })?;
    let parent_shell_name = shell_name(&full_parent);
    let dest_folder: IShellItem = unsafe { SHCreateItemFromParsingName(&parent_shell_name, None) }
        .map_err(|e| TrashRestoreError::OriginalVolumeUnavailable {
            path: target_display.clone(),
            reason: format!("destination folder unavailable: {e}"),
        })?;

    let operation: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
        .map_err(|e| TrashRestoreError::Io {
        path: target_display.clone(),
        reason: e.to_string(),
    })?;
    unsafe { operation.SetOperationFlags(RESTORE_FLAGS) }.map_err(|e| TrashRestoreError::Io {
        path: target_display.clone(),
        reason: e.to_string(),
    })?;

    let sink = ComObject::new(RestoreSink::new(target_path.clone()));
    let new_name_h = HSTRING::from(dest_name.as_os_str());

    // Final destination recheck immediately before queuing/performing the shell move
    // (paired with `RestoreSink::PreMoveItem`'s veto).
    // Any early `?` return below automatically rolls back `recreated_parents` on drop.
    if fs::symlink_metadata(&target_path).is_ok() {
        return Err(TrashRestoreError::Collision {
            path: target_display,
        });
    }

    unsafe {
        operation.MoveItem(
            &shell_item,
            &dest_folder,
            &new_name_h,
            sink.as_interface::<IFileOperationProgressSink>(),
        )
    }
    .map_err(|e| TrashRestoreError::Refused {
        path: target_display.clone(),
        reason: e.to_string(),
    })?;

    let batch_error = unsafe { operation.PerformOperations() }.err();
    let status = HRESULT(sink.get().status.load(Ordering::Relaxed));

    if status == S_OK || status == COPYENGINE_S_DONT_PROCESS_CHILDREN {
        return Ok(TrashRestoreOutcome {
            restored_path: target_path,
            recreated_parents: recreated_parents.commit(),
        });
    }

    let code = if status == E_ABORT {
        batch_error.as_ref().map(Error::code).unwrap_or(status)
    } else {
        status
    };

    if is_collision_hresult(code) {
        Err(TrashRestoreError::Collision {
            path: target_display,
        })
    } else if code == COPYENGINE_E_USER_CANCELLED || code == ERROR_CANCELLED.to_hresult() {
        Err(TrashRestoreError::Refused {
            path: target_display,
            reason: "Restore operation cancelled".to_string(),
        })
    } else {
        Err(TrashRestoreError::Refused {
            path: target_display,
            reason: Error::from_hresult(code).to_string(),
        })
    }
}

fn is_collision_hresult(code: HRESULT) -> bool {
    code == COPYENGINE_E_ALREADY_EXISTS_NORMAL
        || code == COPYENGINE_E_ALREADY_EXISTS_READONLY
        || code == COPYENGINE_E_ALREADY_EXISTS_SYSTEM
        || code == COPYENGINE_E_ALREADY_EXISTS_FOLDER
        || code == COPYENGINE_E_DIR_NOT_EMPTY
}

fn purge_in_apartment(
    parsing_name: &OsStr,
    item_ref: &TrashItemRef,
) -> std::result::Result<(), TrashPurgeError> {
    let path_display = item_ref
        .proof
        .display_original_path()
        .unwrap_or_else(|| item_ref.proof.display_name());
    let _apartment = init_sta().map_err(|e| TrashPurgeError::Io {
        path: path_display.clone(),
        reason: e.to_string(),
    })?;

    let found =
        find_recycle_shell_item_by_parsing_name(parsing_name).map_err(|e| TrashPurgeError::Io {
            path: path_display.clone(),
            reason: e.to_string(),
        })?;
    let Some((shell_item, row)) = found else {
        return Err(TrashPurgeError::MissingOrSpent { path: path_display });
    };
    let current_proof = TrashIdentityProof::from_native(
        &row.native_name,
        row.original_path.as_deref(),
        row.deleted_at_secs,
        row.raw_deleted_at.clone(),
    );
    if !current_proof.matches(&item_ref.proof) {
        return Err(TrashPurgeError::MissingOrSpent { path: path_display });
    }

    let operation: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
        .map_err(|e| TrashPurgeError::Io {
        path: path_display.clone(),
        reason: e.to_string(),
    })?;
    unsafe { operation.SetOperationFlags(PURGE_FLAGS) }.map_err(|e| TrashPurgeError::Io {
        path: path_display.clone(),
        reason: e.to_string(),
    })?;

    let sink = ComObject::new(PurgeSink(AtomicI32::new(E_ABORT.0)));
    unsafe {
        operation.DeleteItem(
            &shell_item,
            sink.as_interface::<IFileOperationProgressSink>(),
        )
    }
    .map_err(|e| TrashPurgeError::Refused {
        path: path_display.clone(),
        reason: e.to_string(),
    })?;

    let batch_error = unsafe { operation.PerformOperations() }.err();
    let status = HRESULT(sink.get().0.load(Ordering::Relaxed));

    if status == S_OK || status == COPYENGINE_S_DONT_PROCESS_CHILDREN {
        return Ok(());
    }
    let code = if status == E_ABORT {
        batch_error.as_ref().map(Error::code).unwrap_or(status)
    } else {
        status
    };
    Err(TrashPurgeError::Refused {
        path: path_display,
        reason: refusal_reason(code),
    })
}

fn build_windows_receipt(
    requested_path: &Path,
    parsing_name: OsString,
    row: TrashInventoryItem,
) -> Option<TrashReceipt> {
    let recycle_original_path = row.original_path?;
    if parsing_name.is_empty()
        || row.native_name.is_empty()
        || !same_windows_path(requested_path, &recycle_original_path)
    {
        return None;
    }
    Some(TrashReceipt::windows(
        requested_path.to_path_buf(),
        WindowsTrashReceipt {
            parsing_name,
            native_name: row.native_name,
            recycle_original_path,
            deleted_at_secs: row.deleted_at_secs,
            raw_deleted_at: row.raw_deleted_at,
        },
    ))
}

fn recycle_on_sta(paths: &[PathBuf]) -> Result<Vec<Outcome>> {
    let operation: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL)? };
    unsafe { operation.SetOperationFlags(FLAGS)? };
    let items: Vec<_> = paths.iter().map(|p| queue(&operation, p)).collect();
    let mut batch_error = None;
    if items.iter().any(Result::is_ok) {
        batch_error = unsafe { operation.PerformOperations() }.err();
    }

    // Collect any succeeded items whose PostDeleteItem shell item lacked full
    // Recycle Bin properties (deleted-from / date-deleted): read the companion
    // `$I*` sidecar directly from disk first (O(1)), and fall back to COM
    // Recycle Bin enumeration only if `$I*` cannot be read.
    let mut captured: Vec<Option<(OsString, TrashInventoryItem)>> = Vec::with_capacity(paths.len());
    let mut lookup_keys: Vec<String> = Vec::new();
    for item in &items {
        let mut entry = item.as_ref().ok().and_then(|sink| {
            let status = HRESULT(sink.get().status.load(Ordering::Relaxed));
            if status == S_OK || status == COPYENGINE_S_DONT_PROCESS_CHILDREN {
                sink.get()
                    .newly_created
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
            } else {
                None
            }
        });
        if let Some((ref parsing_name, ref mut row)) = entry {
            if row.original_path.is_none() || row.raw_deleted_at.is_none() {
                if let Some(disk_row) = fast::read_recycle_item_from_disk(parsing_name) {
                    *row = disk_row;
                } else {
                    let norm = normalized_windows_key(Path::new(parsing_name));
                    if !lookup_keys.contains(&norm) {
                        lookup_keys.push(norm);
                    }
                }
            }
        }
        captured.push(entry);
    }

    let resolved = if lookup_keys.is_empty() {
        HashMap::new()
    } else {
        find_recycle_shell_items_by_parsing_names(&lookup_keys).unwrap_or_default()
    };

    Ok(paths
        .iter()
        .zip(items)
        .zip(captured)
        .map(|((path, item), cap)| {
            let sink = item.map_err(|e| refused(path, e.to_string()))?;
            let status = HRESULT(sink.get().status.load(Ordering::Relaxed));
            // Windows also reports a completed recycle as a move of the whole subtree.
            if status == S_OK || status == COPYENGINE_S_DONT_PROCESS_CHILDREN {
                let receipt = cap.and_then(|(parsing_name, row)| {
                    if row.original_path.is_some() && row.raw_deleted_at.is_some() {
                        build_windows_receipt(path, parsing_name, row)
                    } else {
                        let norm = normalized_windows_key(Path::new(&parsing_name));
                        resolved
                            .get(&norm)
                            .cloned()
                            .and_then(|(bin_name, bin_row)| {
                                build_windows_receipt(path, bin_name, bin_row)
                            })
                    }
                });
                match receipt {
                    Some(receipt) => Ok(TrashMoveOutcome::Restorable(receipt)),
                    None => Ok(TrashMoveOutcome::MovedWithoutReceipt {
                        reason: WINDOWS_TRASH_UNDO_UNAVAILABLE.into(),
                    }),
                }
            } else {
                // An unprocessed item never gets a PostDeleteItem callback. Retrying
                // it could repeat a UAC prompt the user already declined.
                let code = if status == E_ABORT {
                    batch_error.as_ref().map(Error::code).unwrap_or(status)
                } else {
                    status
                };
                Err(refused(path, refusal_reason(code)))
            }
        })
        .collect())
}

fn refusal_reason(code: HRESULT) -> String {
    if code == COPYENGINE_E_USER_CANCELLED || code == ERROR_CANCELLED.to_hresult() {
        "Recycle Bin operation cancelled".into()
    } else if code == COPYENGINE_S_USER_IGNORED || code == E_ABORT {
        "Windows skipped or refused the Recycle Bin operation".into()
    } else {
        Error::from_hresult(code).to_string()
    }
}

fn queue(operation: &IFileOperation, path: &Path) -> Result<ComObject<RecycleSink>> {
    if path.file_name().is_none() {
        return Err(Error::new(
            E_INVALIDARG,
            "Select a file or folder below the drive root",
        ));
    }
    let full = std::path::absolute(path).map_err(|e| Error::new(E_FAIL, e.to_string()))?;
    let name = shell_name(&full);
    if name.contains(&0) {
        return Err(Error::from_hresult(E_INVALIDARG));
    }
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(&name, None)? };
    let sink = ComObject::new(RecycleSink::new());
    unsafe { operation.DeleteItem(&item, sink.as_interface::<IFileOperationProgressSink>())? };
    Ok(sink)
}

// The shell parser wants DOS names. Keep the original spelling if stripping
// the prefix would change the target (for example a literal trailing dot).
fn shell_name(path: &Path) -> HSTRING {
    if let Some(share) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\UNC\")) {
        // dunce validates components of drive paths; apply the same check to
        // server, share and descendants before converting a verbatim UNC path.
        let check = PathBuf::from(format!(r"\\?\C:\{share}"));
        if dunce::simplified(&check) != check {
            return HSTRING::from(format!(r"\\{share}"));
        }
    }
    HSTRING::from(dunce::simplified(path).as_os_str())
}

#[implement(IFileOperationProgressSink)]
struct RecycleSink {
    status: AtomicI32,
    newly_created: Mutex<Option<(OsString, TrashInventoryItem)>>,
}

impl RecycleSink {
    fn new() -> Self {
        Self {
            status: AtomicI32::new(E_ABORT.0),
            newly_created: Mutex::new(None),
        }
    }
}

// Only the two delete callbacks carry state. Each queued item has its own sink.
impl IFileOperationProgressSink_Impl for RecycleSink_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<'_, IShellItem>) -> Result<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            return Err(Error::new(E_ABORT, "This item cannot be recycled"));
        }
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        status: HRESULT,
        psi_newly_created: Ref<'_, IShellItem>,
    ) -> Result<()> {
        self.status.store(status.0, Ordering::Relaxed);
        if status == S_OK || status == COPYENGINE_S_DONT_PROCESS_CHILDREN {
            if let Some(created) = psi_newly_created.as_ref() {
                if let Some(captured) = read_recycle_shell_item(created) {
                    let mut guard = self
                        .newly_created
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if guard.is_none() {
                        *guard = Some(captured);
                    }
                }
            }
        }
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Progress sink for Recycle Bin restore (`IFileOperation::MoveItem`).
///
/// Vetoes any overwrite, silent rename, or folder merge in `PreMoveItem` and
/// rechecks destination occupancy immediately before the move.
#[implement(IFileOperationProgressSink)]
struct RestoreSink {
    target_path: PathBuf,
    status: AtomicI32,
}

impl RestoreSink {
    fn new(target_path: PathBuf) -> Self {
        Self {
            target_path,
            status: AtomicI32::new(E_ABORT.0),
        }
    }
}

impl IFileOperationProgressSink_Impl for RestoreSink_Impl {
    fn PreMoveItem(
        &self,
        flags: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        let forbidden = (TSF_OVERWRITE_EXIST.0 as u32) | (TSF_RENAME_EXIST.0 as u32);
        if flags & forbidden != 0 || fs::symlink_metadata(&self.target_path).is_ok() {
            self.status
                .store(COPYENGINE_E_ALREADY_EXISTS_NORMAL.0, Ordering::Relaxed);
            return Err(Error::from_hresult(COPYENGINE_E_ALREADY_EXISTS_NORMAL));
        }
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        status: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        self.status.store(status.0, Ordering::Relaxed);
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, _: Ref<'_, IShellItem>) -> Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Progress sink for permanent Recycle Bin purge (`IFileOperation::DeleteItem`
/// without recycling).
#[implement(IFileOperationProgressSink)]
struct PurgeSink(AtomicI32);

impl IFileOperationProgressSink_Impl for PurgeSink_Impl {
    fn PreDeleteItem(&self, _: u32, _: Ref<'_, IShellItem>) -> Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        status: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        self.0.store(status.0, Ordering::Relaxed);
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declining_the_windows_consent_prompt_reports_cancellation() {
        assert_eq!(
            refusal_reason(COPYENGINE_E_USER_CANCELLED),
            "Recycle Bin operation cancelled"
        );
    }

    #[test]
    fn shell_names_preserve_targets_with_no_equivalent_dos_spelling() {
        for (input, expected) in [
            (r"\\?\C:\a\b", r"C:\a\b"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            (r"\\?\C:\a\b.", r"\\?\C:\a\b."),
            (r"\\?\UNC\server\share\b.", r"\\?\UNC\server\share\b."),
        ] {
            assert_eq!(shell_name(Path::new(input)), expected);
        }
    }

    #[test]
    fn a_recycle_request_allows_consent_and_vetoes_permanent_removal() {
        assert_ne!(FLAGS.0 & FOFX_SHOWELEVATIONPROMPT.0, 0);
        assert_ne!(RESTORE_FLAGS.0 & FOFX_SHOWELEVATIONPROMPT.0, 0);
        assert_eq!(PURGE_FLAGS.0 & FOFX_RECYCLEONDELETE.0, 0);
        assert_eq!(PURGE_FLAGS.0 & FOF_ALLOWUNDO.0, 0);
        let sink = ComObject::new(RecycleSink::new());
        let interface = sink.as_interface::<IFileOperationProgressSink>();
        // The pre-delete callback inspects only the proposed transfer flags.
        unsafe {
            assert!(interface.PreDeleteItem(0, None).is_err());
            assert!(interface
                .PreDeleteItem(TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32, None)
                .is_ok());
        }
    }

    #[test]
    fn windows_recycle_properties_and_key_round_trip_correctly() {
        use std::ffi::OsString;
        use windows::Win32::Foundation::FILETIME;

        // 2026-06-15 12:30:05 UTC = unix 1_781_526_605 -> FILETIME ticks
        let ticks: u64 = 1_781_526_605_u64 * 10_000_000 + 116_444_736_000_000_000;
        let ft = FILETIME {
            dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        assert_eq!(filetime_to_unix_secs(ft), Some(1_781_526_605));
        assert_eq!(
            filetime_to_unix_secs(FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0
            }),
            None
        );

        let parsing = OsString::from(r"C:\$Recycle.Bin\S-1-5-21-1000\$RABC123.txt");
        let key = encode_windows_key(&parsing);
        assert!(key.as_str().starts_with("v1:win:"));
        assert_eq!(decode_windows_key(&key).as_ref(), Some(&parsing));

        let orig = compose_original_path_os(
            Some(OsStr::new(r"C:\Users\u\docs")),
            &OsString::from("report.txt"),
        );
        assert_eq!(orig, Some(PathBuf::from(r"C:\Users\u\docs\report.txt")));
        assert_eq!(
            compose_original_path_os(None, &OsString::from("report.txt")),
            None
        );
    }

    #[test]
    fn restore_sink_vetoes_overwrite_rename_and_occupied_destination() {
        let dir = tempfile::tempdir().expect("tempdir");
        let existing = dir.path().join("occupied.txt");
        std::fs::write(&existing, b"do-not-overwrite").expect("write occupant");
        let free = dir.path().join("vacant.txt");

        let free_sink = ComObject::new(RestoreSink::new(free));
        let free_iface = free_sink.as_interface::<IFileOperationProgressSink>();
        unsafe {
            assert!(free_iface
                .PreMoveItem(0, None, None, PCWSTR::null())
                .is_ok());
            assert!(free_iface
                .PreMoveItem(TSF_OVERWRITE_EXIST.0 as u32, None, None, PCWSTR::null())
                .is_err());
            assert!(free_iface
                .PreMoveItem(TSF_RENAME_EXIST.0 as u32, None, None, PCWSTR::null())
                .is_err());
        }

        let occupied_sink = ComObject::new(RestoreSink::new(existing));
        let occupied_iface = occupied_sink.as_interface::<IFileOperationProgressSink>();
        unsafe {
            assert!(occupied_iface
                .PreMoveItem(0, None, None, PCWSTR::null())
                .is_err());
        }
    }

    /// Opt-in native Windows Recycle Bin round-trip: trashes, lists, restores,
    /// trashes again, verifies collision veto, and purges a uniquely named temp file.
    #[test]
    #[ignore = "touches the real Windows Recycle Bin with a uniquely named temporary file"]
    fn windows_native_recycle_bin_list_restore_and_purge_round_trip() {
        use crate::trash::{OsTrash, Trash, TrashInventory, TrashInventoryOutcome};

        let dir = tempfile::tempdir().expect("tempdir");
        let unique = format!(
            "quickthorn-trash-native-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let file_path = dunce::simplified(&dir.path().canonicalize().unwrap()).join(&unique);
        let payload = b"quickthorn-windows-recycle-bin-round-trip-payload";
        fs::write(&file_path, payload).expect("write unique temp file");

        let trash = OsTrash::new();
        trash.move_to_trash(&file_path).expect("recycle temp file");
        assert!(!file_path.exists());

        // 1. List and find our uniquely named item by original path.
        let inv = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .expect("list Recycle Bin")
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            TrashInventoryOutcome::Unsupported { reason } => {
                panic!("unexpected unsupported: {reason}")
            }
        };
        let found = inv
            .items
            .iter()
            .find(|item| {
                item.original_path.as_deref().map(|p| {
                    p.to_string_lossy()
                        .eq_ignore_ascii_case(&file_path.to_string_lossy())
                }) == Some(true)
            })
            .expect("uniquely named file must appear in Recycle Bin inventory");
        assert!(
            found.deleted_at_secs.is_some(),
            "DateDeleted should be populated"
        );
        assert_eq!(found.size_bytes, Some(payload.len() as u64));

        // 2. Restore it back to its original path and verify identical bytes.
        let item_ref = found.to_ref();
        let restored = trash
            .restore_item(&item_ref, &TrashRestoreTarget::OriginalPath)
            .expect("restore from Recycle Bin");
        assert_eq!(
            fs::read(&restored.restored_path).expect("read restored"),
            payload
        );

        // 3. Trash it again, verify collision veto when destination is occupied, then purge permanently.
        trash.move_to_trash(&file_path).expect("recycle again");
        let inv2 = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .expect("list Recycle Bin second time")
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            TrashInventoryOutcome::Unsupported { reason } => {
                panic!("unexpected unsupported: {reason}")
            }
        };
        let found2 = inv2
            .items
            .iter()
            .find(|item| {
                item.original_path.as_deref().map(|p| {
                    p.to_string_lossy()
                        .eq_ignore_ascii_case(&file_path.to_string_lossy())
                }) == Some(true)
            })
            .expect("second recycled file must appear in Recycle Bin");
        let item2_ref = found2.to_ref();

        fs::write(&file_path, b"occupant-must-survive").expect("write occupant");
        let collision = trash
            .restore_item(&item2_ref, &TrashRestoreTarget::OriginalPath)
            .expect_err("occupied destination must collide");
        assert!(matches!(collision, TrashRestoreError::Collision { .. }));
        assert_eq!(fs::read(&file_path).unwrap(), b"occupant-must-survive");

        trash
            .purge_item(&item2_ref)
            .expect("permanently purge unique file from Recycle Bin");
        let inv3 = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .expect("list Recycle Bin after purge")
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            TrashInventoryOutcome::Unsupported { reason } => {
                panic!("unexpected unsupported: {reason}")
            }
        };
        assert!(
            !inv3.items.iter().any(|item| item.key == found2.key),
            "purged item must no longer appear in Recycle Bin"
        );
    }

    /// The direct listing must hold exactly the shell's items, and rows read
    /// from disk must equal the shell's own. Read-only, on the user's real bin.
    #[test]
    #[ignore = "reads the real Windows Recycle Bin"]
    fn recycle_rows_read_from_disk_equal_the_shell_rows() {
        let _apartment = init_sta().expect("apartment");
        let started = std::time::Instant::now();
        let mut direct = HashMap::new();
        let listing = fast::list_recycle_bin(&AtomicBool::new(false), &mut |batch| {
            direct.extend(batch.into_iter().map(|row| (row.key.clone(), row)));
        })
        .expect("this machine's bins can be read directly");
        eprintln!("direct: {} items in {:?}", direct.len(), started.elapsed());
        assert_eq!(listing.malformed, 0);

        let enum_items = open_recycle_bin_enum().expect("open bin");
        let mut listed = 0;
        for batch in 0.. {
            let mut raw: [Option<IShellItem>; ENUM_BATCH_SIZE] = std::array::from_fn(|_| None);
            let mut fetched = 0;
            unsafe { enum_items.Next(&mut raw, Some(&mut fetched)) }.expect("next");
            let items: Vec<IShellItem> = raw.into_iter().flatten().collect();
            if items.is_empty() {
                break;
            }
            listed += items.len();
            if batch >= 16 {
                // Every item, but the slow full comparison only for the first.
                assert!(read_recycle_batch(&items)
                    .iter()
                    .flatten()
                    .all(|row| direct.get(&row.key) == Some(row)));
                continue;
            }
            let shell: Vec<_> = items
                .iter()
                .map(|item| read_recycle_shell_item(item).map(|(_, row)| row))
                .collect();
            // `assert!`, not `assert_eq!`: a failure must not print the user's file names.
            assert!(
                read_recycle_batch(&items) == shell,
                "disk and shell rows differ"
            );
            assert!(shell
                .iter()
                .flatten()
                .all(|row| direct.get(&row.key) == Some(row)));
        }
        assert_eq!(direct.len(), listed);
    }
}
