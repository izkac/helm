//! [`LocalProvider`]: a [`VfsProvider`] over a real filesystem subtree.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

#[cfg(any(not(windows), test))]
use notify::event::{ModifyKind, RenameMode};
#[cfg(any(not(windows), test))]
use notify::EventKind;
#[cfg(not(windows))]
use notify::{RecursiveMode, Watcher};
#[cfg(windows)]
use quickthorn_platform::dir_enum::{is_bulk_query_unsupported, BulkDirReader, RawDirEntry};
#[cfg(windows)]
use quickthorn_platform::dir_watch::{DirWatchEvent, WindowsDirWatcher};

use crate::error::{Result, VfsError};
#[cfg(not(windows))]
use crate::list_pool::parallel_map;
use crate::list_pool::PoolConfig;
use crate::local_undo::{
    backup_paths, capture_entry_state_like, capture_marker_fingerprint, cheap_entry_identity,
    contains_owned_backup, create_or_validate_marker, discard_quarantine_path, is_internal_name,
    is_owned_internal_path, marker_parent_identity, physical_parent_identity,
    publish_cleanup_marker, remove_marker_if_unchanged, remove_validated_cleanup,
    valid_cleanup_marker, valid_marker_content, valid_marker_content_at,
    validated_marker_is_unchanged, BackupPaths, MarkerPublication, ValidatedCleanup,
    ValidatedMarker,
};
use crate::local_write::{is_staging_name, LocalReadSource, StagedFile};
use crate::name::VfsName;
use crate::provider::{
    Capabilities, CopyBatchItem, CopyBatchOptions, DeleteMode, DirEntry, EntryAttributes,
    FastCopyReport, FileType, GuardedBackupRestoreOutcome, GuardedDeleteOutcome,
    GuardedRelocationOutcome, ListOptions, ListingStream, Metadata, MutationProof, ReadHandle,
    RenameBatchItem, RenameBatchOptions, RenameBatchReport, RenameOptions, SetAttributesRequest,
    StagingTag, TargetKind, UndoBackupTag, VfsProvider, WatchEvent, WatchEventKind, WatchSender,
    WatchStream, WriteHandle, WriteOptions,
};
use crate::vpath::VPath;

#[cfg(any(target_os = "linux", windows))]
#[path = "local_sync.rs"]
mod sync;

#[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
#[path = "local_unix_relocation.rs"]
mod unix_folder_relocation;

impl LocalProvider {
    /// Encode a previously observed folder identity for guarded local relocation.
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
    pub fn native_directory_relocation_identity(
        identity: &quickthorn_platform::folder_identity::FolderIdentity,
    ) -> io::Result<String> {
        unix_folder_relocation::identity_token(identity)
    }
}

#[cfg(all(test, debug_assertions, target_os = "linux", target_env = "gnu"))]
#[path = "local_linux_relocation_tests.rs"]
mod linux_folder_relocation_tests;

/// Pure Win32 component checks, before any native path projection. Keep this
/// provider-local: virtual and Unix namespaces have different naming rules.
/// https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file
#[cfg(windows)]
pub(crate) fn valid_windows_component(name: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<u16> = name.encode_wide().collect();
    if units
        .iter()
        .any(|&unit| unit < 32 || b"<>:\"/\\|?*".iter().any(|&bad| unit == u16::from(bad)))
    {
        return false;
    }
    if units
        .last()
        .is_some_and(|&unit| unit == u16::from(b' ') || unit == u16::from(b'.'))
    {
        return false;
    }
    // Test the exact stem even if a non-Unicode extension follows it. Do not
    // decode lossily or change the original native path used by the caller.
    let end = units
        .iter()
        .position(|&unit| unit == u16::from(b'.'))
        .unwrap_or(units.len());
    let Ok(stem) = String::from_utf16(&units[..end]) else {
        return true;
    };
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

/// [`VfsProvider`] backed by a real directory tree rooted at `root`.
///
/// Every [`VPath`] is resolved relative to `root`:
/// `resolve(vpath) = root.join(seg_0).join(seg_1)...`. A segment is not
/// guaranteed to be one filename: a remote listing can name an entry
/// `C:\x` or `../x`, and `VPath::parse("/a/../b")` keeps the literal
/// segments `["a", "..", "b"]`. [`check_segment`] refuses those with a typed
/// [`VfsError`] before they are joined, so no segment can leave `root`.
pub struct LocalProvider {
    sync_prefix: Option<VPath>,
    root: PathBuf,
    /// Geometry of the per-entry `stat` pool [`Self::list`] fans work
    /// across (Task 7.3). Defaults to [`PoolConfig::detect`]; overridable
    /// via [`Self::with_stat_workers`].
    stat_pool: PoolConfig,
    /// Number of `notify` watchers this provider currently has alive — see
    /// [`WatcherHandle`]. Incremented by [`Self::watch`] once a watcher is
    /// successfully armed, decremented by that watcher's own `Drop`.
    ///
    /// Exists so a test can prove — portably, without `/proc` or platform
    /// handle APIs — that dropping a [`WatchStream`] actually RELEASED the
    /// underlying watcher rather than merely returning promptly. Same
    /// technique, and same motivation, as `list_with_liveness`'s `Arc<()>`
    /// token for the `stat` pool.
    live_watchers: Arc<AtomicUsize>,
    /// Serializes Quickthorn-owned backup transitions with destructive ancestor
    /// checks inside this provider instance.
    mutation_lock: MutationLock,
    /// Lazily detected storage media tier for this root's volume, used to
    /// scale [`VfsProvider::parallel_items`] without thrashing HDDs or USB
    /// media.
    storage_tier: std::sync::OnceLock<quickthorn_platform::drives::StorageTier>,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const RELOCATE_BEFORE_QUARANTINE: u8 = 0;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const RELOCATE_AFTER_QUARANTINE: u8 = 1;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const RELOCATE_BEFORE_PUBLISH: u8 = 2;

pub(crate) struct RootMutationLock {
    #[cfg(debug_assertions)]
    contention_hook: Mutex<Option<Box<dyn FnMut() + Send>>>,
}

pub(crate) type MutationLock = Arc<RootMutationLock>;

enum PreparedStash {
    Replay {
        paths: BackupPaths,
        marker: ValidatedMarker,
    },
    Fresh {
        paths: BackupPaths,
        fingerprint: [u8; 32],
        source_identity: [u8; 44],
    },
}

struct DiscardQuarantine {
    backup: PathBuf,
    marker: PathBuf,
}

enum DiscardPosition {
    Original(ValidatedMarker),
    BackupQuarantined(ValidatedMarker),
    Quarantined(ValidatedMarker),
    Cleanup(ValidatedCleanup),
}

struct LocatedBackup {
    original: BackupPaths,
    quarantine: DiscardQuarantine,
    position: DiscardPosition,
    #[cfg(target_os = "linux")]
    _recovery_anchor: Option<Arc<fs::File>>,
}

const DISCARD_BEFORE_QUARANTINE: u8 = 0;
const DISCARD_AFTER_BACKUP_QUARANTINE: u8 = 1;
const DISCARD_AFTER_PAIR_QUARANTINE: u8 = 2;
const DISCARD_AFTER_CLEANUP_STATE: u8 = 3;
const DISCARD_AFTER_DESCENDANT_REMOVAL: u8 = 4;
const DISCARD_AFTER_BACKUP_REMOVAL: u8 = 5;

fn discard_quarantine_paths(paths: &BackupPaths) -> Result<DiscardQuarantine> {
    Ok(DiscardQuarantine {
        backup: discard_quarantine_path(&paths.backup).ok_or_else(|| VfsError::InvalidInput {
            message: "undo backup has no deterministic quarantine path".to_owned(),
        })?,
        marker: discard_quarantine_path(&paths.marker).ok_or_else(|| VfsError::InvalidInput {
            message: "undo marker has no deterministic quarantine path".to_owned(),
        })?,
    })
}

/// Parallel item width: ×8 `std::fs::copy` measured ≈2.4–3.3k files/s vs ≈1.1–1.3k ×1 on NTFS (2026-09-25/26); tune freely, the spec only requires > 1.
///
/// Re-measured on Windows after the stat-free no-replace publish and the
/// small-file read + write path (task 6b.3 of `copy-engine-throughput`;
/// `engine_overhead_probe::local_engine_matrix` with `PROBE_PRODUCTION`:
/// journal on, `MountedProvider` + identity; files/s, medians): 5000 × 5 KB
/// width 2/4/8 = 1358/1370/1342, 2000 × 64 KiB = 1322/1361/1321, 256 × 1 MiB
/// = 914/1065/1219. Small files are flat from 2 to 8 (the serialising
/// same-directory rename caps them); larger files keep gaining up to 8, so 8
/// stays, on every platform (Linux and macOS were not re-measured).
/// Default local parallelism for SSD/NVMe/unknown volumes.
const LOCAL_PARALLEL_ITEMS: usize = 8;

/// Process-wide cached drive probe so multiple [`LocalProvider`] mounts on the
/// same volume share one OS storage-tier probe.
pub(crate) fn shared_drive_cache() -> &'static quickthorn_platform::drives::DriveCache {
    static CACHE: std::sync::OnceLock<quickthorn_platform::drives::DriveCache> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(quickthorn_platform::drives::DriveCache::native)
}

/// Map a volume [`quickthorn_platform::drives::StorageTier`] to safe item concurrency.
/// Always returns `>= 2` so local providers keep parallel-batch capability,
/// while throttling rotational/removable media and network mounts.
fn parallel_items_for_storage_tier(tier: quickthorn_platform::drives::StorageTier) -> usize {
    use quickthorn_platform::drives::StorageTier;
    match tier {
        StorageTier::Hdd | StorageTier::Removable => 2,
        StorageTier::Network => 4,
        StorageTier::Nvme | StorageTier::Ssd | StorageTier::Unknown => LOCAL_PARALLEL_ITEMS,
    }
}

/// Recovery is exceptional, but remains bounded even on hostile directory trees.
#[cfg(any(target_os = "linux", windows))]
const RECOVERY_SCAN_BUDGET: usize = 100_000;
#[cfg(any(target_os = "linux", windows))]
type PhysicalEntryIdentity = (u64, u64);
#[cfg(any(target_os = "linux", windows))]
type PhysicalCandidateKey = (PhysicalEntryIdentity, Option<PhysicalEntryIdentity>);

#[cfg(target_os = "linux")]
struct RecoveryRoot {
    descriptor: Arc<fs::File>,
    path: PathBuf,
    device: u64,
    inode: u64,
}

fn path_exists(path: &Path, dest: &VPath) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(map_io_error(&err, dest)),
    }
}

#[cfg(any(target_os = "linux", windows))]
fn consume_recovery_budget(budget: &mut usize, dest: &VPath) -> Result<()> {
    if *budget == 0 {
        return Err(VfsError::InvalidInput {
            message: format!(
                "bounded undo recovery scan budget exceeded for {}",
                dest.display()
            ),
        });
    }
    *budget -= 1;
    Ok(())
}

#[cfg(target_os = "linux")]
fn add_recovery_root(roots: &mut Vec<RecoveryRoot>, path: &Path, dest: &VPath) -> Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    let descriptor = fs::File::open(path).map_err(|err| map_io_error(&err, dest))?;
    let metadata = descriptor
        .metadata()
        .map_err(|err| map_io_error(&err, dest))?;
    if !metadata.is_dir() {
        return Err(VfsError::NotADirectory {
            path: dest.display(),
        });
    }
    if roots
        .iter()
        .any(|root| (root.device, root.inode) == (metadata.dev(), metadata.ino()))
    {
        return Ok(());
    }
    let descriptor = Arc::new(descriptor);
    let proc_path = PathBuf::from(format!("/proc/self/fd/{}", descriptor.as_raw_fd()));
    roots.push(RecoveryRoot {
        descriptor,
        path: proc_path,
        device: metadata.dev(),
        inode: metadata.ino(),
    });
    Ok(())
}

#[cfg(target_os = "linux")]
fn physical_candidate_key(candidate: &LocatedBackup, dest: &VPath) -> Result<PhysicalCandidateKey> {
    use std::os::unix::fs::MetadataExt;

    let marker = match &candidate.position {
        DiscardPosition::Original(_) | DiscardPosition::BackupQuarantined(_) => {
            &candidate.original.marker
        }
        DiscardPosition::Quarantined(_) | DiscardPosition::Cleanup(_) => {
            &candidate.quarantine.marker
        }
    };
    let marker_metadata = fs::symlink_metadata(marker).map_err(|err| map_io_error(&err, dest))?;
    let backup = match &candidate.position {
        DiscardPosition::Original(_) => Some(&candidate.original.backup),
        DiscardPosition::BackupQuarantined(_) | DiscardPosition::Quarantined(_) => {
            Some(&candidate.quarantine.backup)
        }
        DiscardPosition::Cleanup(cleanup) if cleanup.backup_present => {
            Some(&candidate.quarantine.backup)
        }
        DiscardPosition::Cleanup(_) => None,
    };
    let backup_identity = match backup {
        Some(path) => {
            let metadata = fs::symlink_metadata(path).map_err(|err| map_io_error(&err, dest))?;
            Some((metadata.dev(), metadata.ino()))
        }
        None => None,
    };
    Ok((
        (marker_metadata.dev(), marker_metadata.ino()),
        backup_identity,
    ))
}

#[cfg(windows)]
fn physical_candidate_key(candidate: &LocatedBackup, dest: &VPath) -> Result<PhysicalCandidateKey> {
    let identity = |path: &Path| -> Result<PhysicalEntryIdentity> {
        match crate::local_undo::observe_identity(path).map_err(|err| map_io_error(&err, dest))? {
            Some((device, inode, _)) => Ok((device, inode)),
            None => Err(VfsError::Unsupported {
                op: "local_undo_recovery",
            }),
        }
    };
    let marker = match &candidate.position {
        DiscardPosition::Original(_) | DiscardPosition::BackupQuarantined(_) => {
            &candidate.original.marker
        }
        DiscardPosition::Quarantined(_) | DiscardPosition::Cleanup(_) => {
            &candidate.quarantine.marker
        }
    };
    let backup = match &candidate.position {
        DiscardPosition::Original(_) => Some(&candidate.original.backup),
        DiscardPosition::BackupQuarantined(_) | DiscardPosition::Quarantined(_) => {
            Some(&candidate.quarantine.backup)
        }
        DiscardPosition::Cleanup(cleanup) if cleanup.backup_present => {
            Some(&candidate.quarantine.backup)
        }
        DiscardPosition::Cleanup(_) => None,
    };
    let backup_identity = match backup {
        Some(path) => Some(identity(path)?),
        None => None,
    };
    Ok((identity(marker)?, backup_identity))
}

pub(crate) struct BoundRoot {
    sync_prefix: Option<VPath>,
    #[cfg(target_os = "linux")]
    _descriptor: fs::File,
    #[cfg(target_os = "linux")]
    accepted_entry: RootIdentity,
    #[cfg(target_os = "linux")]
    accepted_directory: RootIdentity,
    #[cfg(target_os = "linux")]
    accepted_mount_id: Option<u64>,
    /// Held without delete sharing, so non-drive roots cannot be renamed or
    /// removed while bound; NTFS also refuses to rename an ancestor of an
    /// open handle, which pins the whole textual path. `None` for fixed drive
    /// roots (`C:\`, `S:\`), which cannot be renamed or replaced.
    #[cfg(windows)]
    _handle: Option<fs::File>,
    #[cfg(windows)]
    is_drive_root: bool,
    #[cfg(windows)]
    accepted_entry: RootIdentity,
    #[cfg(windows)]
    accepted_directory: RootIdentity,
    /// Only NTFS keeps a file ID stable across rename and unique while the
    /// file lives; FAT/exFAT derive it from the directory entry position.
    #[cfg(windows)]
    ntfs: bool,
    textual_root: PathBuf,
    base: PathBuf,
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Clone, Copy, PartialEq, Eq)]
struct RootIdentity {
    device: u64,
    inode: u64,
    mode: u32,
}

#[cfg(windows)]
impl RootIdentity {
    /// `false` when the volume could not tell this folder from another one.
    /// Nothing may be proved against such a root.
    fn is_proved(self) -> bool {
        self.inode != 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StrongPathGeometry {
    Stable,
    #[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
    Missing,
    Unsupported,
}

#[cfg(target_os = "linux")]
fn root_identity(metadata: &fs::Metadata) -> RootIdentity {
    use std::os::unix::fs::MetadataExt;

    RootIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
        mode: metadata.mode(),
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn path_mount_id(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `status` is initialized by `statx`, and `path` is a live
    // NUL-terminated pathname for the duration of the call.
    let mut status: libc::statx = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::statx(
            libc::AT_FDCWD,
            path.as_ptr(),
            0,
            libc::STATX_MNT_ID,
            &mut status,
        )
    };
    (result == 0 && status.stx_mask & libc::STATX_MNT_ID != 0).then_some(status.stx_mnt_id)
}

/// musl's `libc` crate does not expose `statx` / `STATX_MNT_ID`. Without a
/// mount id the relocation probe stays on device+inode only (the
/// `accepted_mount_id.is_some()` guard already treats this as unsupported).
#[cfg(all(target_os = "linux", not(target_env = "gnu")))]
fn path_mount_id(_path: &Path) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
const RELOCATION_XATTR: &[u8] = b"user.helm.relocation-v1\0";

#[cfg(target_os = "linux")]
fn relocation_xattr_path(path: &Path, vpath: &VPath) -> Result<std::ffi::CString> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    CString::new(path.as_os_str().as_bytes()).map_err(|_| VfsError::InvalidInput {
        message: format!("{} contains an interior NUL byte", vpath.display()),
    })
}

#[cfg(target_os = "linux")]
fn read_relocation_identity(path: &Path, vpath: &VPath) -> Result<Option<[u8; 16]>> {
    let path = relocation_xattr_path(path, vpath)?;
    let mut token = [0_u8; 16];
    // SAFETY: both pointers reference live buffers of the stated lengths.
    let read = unsafe {
        libc::lgetxattr(
            path.as_ptr(),
            RELOCATION_XATTR.as_ptr().cast(),
            token.as_mut_ptr().cast(),
            token.len(),
        )
    };
    if read == token.len() as isize {
        return Ok(Some(token));
    }
    if read >= 0 {
        return Err(VfsError::InvalidInput {
            message: format!("{} has an invalid relocation identity", vpath.display()),
        });
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ENODATA) {
        return Ok(None);
    }
    if matches!(
        error.raw_os_error(),
        Some(libc::EOPNOTSUPP) | Some(libc::EPERM)
    ) {
        return Err(VfsError::Unsupported {
            op: "capture_relocation_identity",
        });
    }
    Err(map_io_error(&error, vpath))
}

#[cfg(target_os = "linux")]
fn create_relocation_identity(path: &Path, vpath: &VPath) -> Result<[u8; 16]> {
    use std::io::Read;

    if let Some(token) = read_relocation_identity(path, vpath)? {
        return Ok(token);
    }
    let mut token = [0_u8; 16];
    fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut token))
        .map_err(|error| VfsError::Io {
            message: format!(
                "cannot mint relocation identity for {}: {error}",
                vpath.display()
            ),
        })?;
    let c_path = relocation_xattr_path(path, vpath)?;
    // SAFETY: both pointers reference live buffers of the stated lengths.
    let result = unsafe {
        libc::lsetxattr(
            c_path.as_ptr(),
            RELOCATION_XATTR.as_ptr().cast(),
            token.as_ptr().cast(),
            token.len(),
            libc::XATTR_CREATE,
        )
    };
    if result == 0 {
        return Ok(token);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::AlreadyExists {
        return read_relocation_identity(path, vpath)?.ok_or_else(|| VfsError::InvalidInput {
            message: format!("{} lost its relocation identity", vpath.display()),
        });
    }
    if matches!(
        error.raw_os_error(),
        Some(libc::EOPNOTSUPP) | Some(libc::EPERM)
    ) {
        return Err(VfsError::Unsupported {
            op: "capture_relocation_identity",
        });
    }
    Err(map_io_error(&error, vpath))
}

#[cfg(target_os = "linux")]
fn relocation_identity_text(token: [u8; 16]) -> String {
    let mut encoded = String::with_capacity(32);
    for byte in token {
        use std::fmt::Write;
        let _ = write!(encoded, "{byte:02x}");
    }
    format!("local-linux-xattr-v1:{encoded}")
}

/// The entry's current relocation token, or `None` when it carries none.
#[cfg(target_os = "linux")]
fn current_relocation_identity(path: &Path, vpath: &VPath) -> Result<Option<String>> {
    Ok(read_relocation_identity(path, vpath)?.map(relocation_identity_text))
}

#[cfg(windows)]
const WINDOWS_DIRECTORY_RELOCATION: &str = "local-windows-directory-v1:";

#[cfg(windows)]
fn windows_directory_key(path: &Path, vpath: &VPath) -> Result<[u64; 4]> {
    let (metadata, link) = quickthorn_platform::fs_no_follow::metadata(path)
        .map_err(|error| map_io_error(&error, vpath))?;
    if link || !metadata.is_dir() {
        return crate::unsupported("capture_directory_relocation_identity");
    }
    quickthorn_platform::fs_no_follow::entry_identity(path)
        .map_err(|error| map_io_error(&error, vpath))
}

#[cfg(windows)]
fn windows_directory_token([volume, low, high, birth]: [u64; 4]) -> String {
    format!("{WINDOWS_DIRECTORY_RELOCATION}{volume:016x}:{high:016x}{low:016x}:{birth:016x}")
}

#[cfg(windows)]
fn windows_directory_identity(
    [volume, low, high, _]: [u64; 4],
) -> Result<quickthorn_platform::folder_identity::FolderIdentity> {
    use quickthorn_platform::folder_identity::{FolderIdentity, IdentityPlatform};
    let file = (u128::from(high) << 64 | u128::from(low)).to_le_bytes();
    FolderIdentity::new(
        IdentityPlatform::Windows,
        &volume.to_le_bytes(),
        &file,
        None,
    )
    .map_err(|error| VfsError::InvalidInput {
        message: error.to_string(),
    })
}

/// NTFS keeps a file ID across a same-volume rename and never gives it to
/// another file, so the token is intrinsic: volume serial, 128-bit file ID and
/// (which may change, see [`same_relocated_entry`]) creation time, read without
/// following a final link. Content changes keep it; a replacement (a new object
/// under the name) does not.
#[cfg(windows)]
fn current_relocation_identity(path: &Path, vpath: &VPath) -> Result<Option<String>> {
    match quickthorn_platform::fs_no_follow::entry_identity(path) {
        Ok(identity) => Ok(Some(windows_relocation_token(identity))),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Err(VfsError::Unsupported {
            op: "capture_relocation_identity",
        }),
        Err(error) => Err(map_io_error(&error, vpath)),
    }
}

#[cfg(windows)]
fn windows_relocation_token([volume, low, high, birth]: [u64; 4]) -> String {
    format!("local-windows-fileid-v1:{volume:016x}:{high:016x}{low:016x}:{birth:016x}")
}

/// Whether two relocation tokens name the same entry.
///
/// The creation time at the end may differ: on a name freed within the last 15
/// seconds Windows gives a file the creation time of the one that was there
/// before. The file ID alone tells entries apart, because NTFS changes part of
/// it each time it reuses a record.
fn same_relocated_entry(current: &str, recorded: &str) -> bool {
    current == recorded
        || cfg!(windows)
            && current
                .rsplit_once(':')
                .zip(recorded.rsplit_once(':'))
                .is_some_and(|((current, _), (recorded, _))| current == recorded)
}

#[cfg(windows)]
fn is_windows_drive_root(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut comps = path.components();
    matches!(
        (comps.next(), comps.next(), comps.next()),
        (
            Some(Component::Prefix(prefix)),
            Some(Component::RootDir),
            None
        ) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    )
}

#[cfg(windows)]
fn cached_windows_drive_root(root: &Path) -> Option<(RootIdentity, bool)> {
    static CACHE: std::sync::OnceLock<
        Mutex<std::collections::HashMap<PathBuf, (RootIdentity, bool)>>,
    > = std::sync::OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let key = root.to_path_buf();
    if let Some(hit) = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .copied()
    {
        return Some(hit);
    }
    use std::os::windows::fs::OpenOptionsExt;
    let handle = fs::OpenOptions::new()
        .access_mode(0x80)
        .share_mode(0x1 | 0x2 | 0x4)
        .custom_flags(0x0200_0000)
        .open(root)
        .ok()?;
    let (device, inode, mode) = crate::local_undo::handle_identity(&handle)?;
    if mode & 0x10 == 0 {
        return None;
    }
    let id = RootIdentity {
        device,
        inode,
        mode,
    };
    let ntfs = windows_volume_is_ntfs(device, &handle);
    map.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key, (id, ntfs));
    Some((id, ntfs))
}

#[cfg(windows)]
fn windows_volume_is_ntfs(volume_serial: u64, handle: &fs::File) -> bool {
    static CACHE: std::sync::OnceLock<Mutex<std::collections::HashMap<u64, bool>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Some(&cached) = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&volume_serial)
    {
        return cached;
    }
    let ntfs = quickthorn_platform::fs_no_follow::volume_file_system(handle)
        .is_ok_and(|name| name == "NTFS");
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(volume_serial, ntfs);
    ntfs
}

#[cfg(windows)]
fn windows_root_identity(path: &Path, follow: bool) -> io::Result<RootIdentity> {
    handle_root_identity(&quickthorn_platform::fs_no_follow::open_node(path, follow)?)
}

/// The identity of a root from its open handle.
///
/// Some network servers, FAT, exFAT and ReFS give no file ID that Quickthorn can use.
/// Only Undo needs one, so such a root gets a zero ID, which no real one has:
/// see [`RootIdentity::is_proved`]. Its held handle still pins the folder.
#[cfg(windows)]
fn handle_root_identity(handle: &fs::File) -> io::Result<RootIdentity> {
    use std::os::windows::fs::MetadataExt;

    if let Some((device, inode, mode)) = crate::local_undo::handle_identity(handle) {
        return Ok(RootIdentity {
            device,
            inode,
            mode,
        });
    }
    let mode = handle.metadata()?.file_attributes()
        & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT);
    Ok(RootIdentity {
        device: 0,
        inode: 0,
        mode,
    })
}

#[cfg(windows)]
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
#[cfg(windows)]
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
#[cfg(windows)]
const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
#[cfg(windows)]
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

/// `FILE_ATTRIBUTE_DIRECTORY` set and `FILE_ATTRIBUTE_REPARSE_POINT` clear:
/// a plain directory, not a junction, mount point or symlink.
#[cfg(windows)]
fn windows_plain_directory(mode: u32) -> bool {
    mode & FILE_ATTRIBUTE_DIRECTORY != 0 && mode & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

impl BoundRoot {
    pub(crate) fn open(root: &Path) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::MetadataExt;

            let root_entry = fs::symlink_metadata(root).map_err(|err| VfsError::Io {
                message: format!("cannot read the folder {}: {err}", root.display()),
            })?;
            let descriptor = fs::File::open(root).map_err(|err| VfsError::Io {
                message: format!("cannot open the folder {}: {err}", root.display()),
            })?;
            let accepted = descriptor.metadata().map_err(|err| VfsError::Io {
                message: format!("cannot read the folder {}: {err}", root.display()),
            })?;
            if !accepted.is_dir() {
                return Err(VfsError::NotADirectory {
                    path: root.display().to_string(),
                });
            }
            let base = PathBuf::from(format!("/proc/self/fd/{}", descriptor.as_raw_fd()));
            let proc_view = fs::metadata(&base).map_err(|err| VfsError::Io {
                message: format!(
                    "cannot open the folder {} through /proc/self/fd: {err}",
                    root.display()
                ),
            })?;
            if !proc_view.is_dir()
                || (proc_view.dev(), proc_view.ino()) != (accepted.dev(), accepted.ino())
            {
                return Err(VfsError::Io {
                    message: format!(
                        "the folder {} was replaced while Quickthorn was opening it",
                        root.display()
                    ),
                });
            }
            Ok(Self {
                sync_prefix: None,
                _descriptor: descriptor,
                accepted_entry: root_identity(&root_entry),
                accepted_directory: root_identity(&accepted),
                accepted_mount_id: path_mount_id(&base),
                textual_root: root.to_path_buf(),
                base,
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;

            if is_windows_drive_root(root) {
                if let Some((accepted, ntfs)) = cached_windows_drive_root(root) {
                    return Ok(Self {
                        sync_prefix: None,
                        _handle: None,
                        is_drive_root: true,
                        accepted_entry: accepted,
                        accepted_directory: accepted,
                        ntfs,
                        textual_root: root.to_path_buf(),
                        base: root.to_path_buf(),
                    });
                }
            }

            let cannot_bind = |err: io::Error| VfsError::Io {
                message: format!("cannot open the folder {}: {err}", root.display()),
            };
            let accepted_entry = windows_root_identity(root, false).map_err(cannot_bind)?;
            // FILE_SHARE_READ | FILE_SHARE_WRITE, deliberately not
            // FILE_SHARE_DELETE; FILE_FLAG_BACKUP_SEMANTICS opens a directory.
            let handle = fs::OpenOptions::new()
                .access_mode(0x80) // FILE_READ_ATTRIBUTES
                .share_mode(0x1 | 0x2)
                .custom_flags(0x0200_0000)
                .open(root)
                .map_err(cannot_bind)?;
            let accepted = handle_root_identity(&handle).map_err(cannot_bind)?;
            if accepted.mode & 0x10 == 0 {
                return Err(VfsError::NotADirectory {
                    path: root.display().to_string(),
                });
            }
            let ntfs = accepted.is_proved() && windows_volume_is_ntfs(accepted.device, &handle);
            Ok(Self {
                sync_prefix: None,
                _handle: Some(handle),
                is_drive_root: false,
                accepted_entry,
                accepted_directory: accepted,
                ntfs,
                textual_root: root.to_path_buf(),
                base: root.to_path_buf(),
            })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            Ok(Self {
                sync_prefix: None,
                textual_root: root.to_path_buf(),
                base: root.to_path_buf(),
            })
        }
    }

    pub(crate) fn resolve(&self, path: &VPath) -> Result<PathBuf> {
        resolve_from_root(
            &self.base,
            sync_relative(self.sync_prefix.as_ref(), path)?.as_ref(),
        )
    }

    pub(crate) fn revalidate(&self) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            let current_entry =
                fs::symlink_metadata(&self.textual_root).map_err(|err| VfsError::InvalidInput {
                    message: format!(
                        "the folder {} changed while Quickthorn was waiting to write there: {err}",
                        self.textual_root.display()
                    ),
                })?;
            let current_directory =
                fs::metadata(&self.textual_root).map_err(|err| VfsError::InvalidInput {
                    message: format!(
                        "the folder {} is no longer the one Quickthorn opened: {err}",
                        self.textual_root.display()
                    ),
                })?;
            if root_identity(&current_entry) != self.accepted_entry
                || !current_directory.is_dir()
                || root_identity(&current_directory) != self.accepted_directory
            {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "the folder {} changed while Quickthorn was waiting to write there",
                        self.textual_root.display()
                    ),
                });
            }
        }
        #[cfg(windows)]
        {
            if self.is_drive_root {
                return Ok(());
            }
            let current_entry = windows_root_identity(&self.textual_root, false).ok();
            let entry_matches = current_entry == Some(self.accepted_entry);
            // When the accepted root is a plain (non-reparse) directory,
            // `accepted_entry == accepted_directory` and matching the no-follow
            // node already proves the resolved directory has not changed.
            let dir_matches = if entry_matches
                && self.accepted_entry == self.accepted_directory
                && windows_plain_directory(self.accepted_entry.mode)
            {
                true
            } else {
                windows_root_identity(&self.textual_root, true).ok()
                    == Some(self.accepted_directory)
            };
            if !entry_matches || !dir_matches {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "the folder {} changed while Quickthorn was waiting to write there",
                        self.textual_root.display()
                    ),
                });
            }
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = &self.textual_root;
        Ok(())
    }

    fn strong_path_geometry(&self, path: &VPath) -> StrongPathGeometry {
        let Ok(path) = sync_relative(self.sync_prefix.as_ref(), path) else {
            return StrongPathGeometry::Unsupported;
        };
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;

            let mut current = self.base.clone();
            for segment in path
                .segments()
                .iter()
                .take(path.segments().len().saturating_sub(1))
            {
                current.push(segment.as_os_str());
                match fs::symlink_metadata(&current) {
                    Ok(metadata)
                        if metadata.is_dir()
                            && !metadata.file_type().is_symlink()
                            && metadata.dev() == self.accepted_directory.device
                            && path_mount_id(&current) == self.accepted_mount_id
                            && self.accepted_mount_id.is_some() => {}
                    Ok(_) => return StrongPathGeometry::Unsupported,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        return StrongPathGeometry::Missing;
                    }
                    Err(_) => return StrongPathGeometry::Unsupported,
                }
            }
            StrongPathGeometry::Stable
        }
        #[cfg(windows)]
        {
            // Synchronization binds a provider to one folder only after it has
            // checked and pinned that folder itself, on a server too.
            if !(self.ntfs || self.sync_prefix.is_some())
                || !windows_plain_directory(self.accepted_directory.mode)
            {
                return StrongPathGeometry::Unsupported;
            }
            let mut current = self.base.clone();
            for segment in path
                .segments()
                .iter()
                .take(path.segments().len().saturating_sub(1))
            {
                current.push(segment.as_os_str());
                // A Windows directory cannot cross volumes or alias another
                // path without `FILE_ATTRIBUTE_REPARSE_POINT`, so a single
                // `GetFileAttributesW` proves a plain same-volume ancestor
                // without opening a handle per segment.
                match quickthorn_platform::fs_no_follow::windows_file_attributes(&current) {
                    Ok(attrs) if windows_plain_directory(attrs) => {}
                    Ok(_) => return StrongPathGeometry::Unsupported,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        return StrongPathGeometry::Missing;
                    }
                    Err(_) => return StrongPathGeometry::Unsupported,
                }
            }
            StrongPathGeometry::Stable
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = path;
            StrongPathGeometry::Unsupported
        }
    }

    /// The relocation identity of the entry at `real` when no link leads to it:
    /// one open instead of a look at every folder above. `None` only means that
    /// this cannot tell.
    #[cfg(windows)]
    fn relocation_identity_in_place(&self, real: &Path) -> Option<String> {
        let (identity, in_place) =
            quickthorn_platform::fs_no_follow::entry_identity_in_place(real).ok()?;
        (in_place && self.ntfs && identity[0] == self.accepted_directory.device)
            .then(|| windows_relocation_token(identity))
    }

    #[cfg(windows)]
    pub(crate) fn opened_here(&self, file: &fs::File, real: &Path) -> bool {
        self.ntfs
            && windows_plain_directory(self.accepted_directory.mode)
            && quickthorn_platform::fs_no_follow::opened_in_place(file, real)
            && quickthorn_platform::fs_no_follow::file_id_only(file)
                .is_ok_and(|(volume, _)| volume == self.accepted_directory.device)
    }

    pub(crate) fn strong_path_supported(&self, path: &VPath) -> bool {
        self.strong_path_geometry(path) == StrongPathGeometry::Stable
    }

    fn require_strong_path(
        &self,
        path: &VPath,
        op: &'static str,
        allow_missing: bool,
    ) -> Result<()> {
        match self.strong_path_geometry(path) {
            StrongPathGeometry::Stable => Ok(()),
            StrongPathGeometry::Missing if allow_missing => Ok(()),
            StrongPathGeometry::Missing | StrongPathGeometry::Unsupported => {
                Err(VfsError::Unsupported { op })
            }
        }
    }
}

impl RootMutationLock {
    pub(crate) fn new(_root: PathBuf) -> Self {
        Self {
            #[cfg(debug_assertions)]
            contention_hook: Mutex::new(None),
        }
    }

    #[cfg(debug_assertions)]
    fn set_contention_hook(&self, hook: Option<Box<dyn FnMut() + Send>>) {
        *self
            .contention_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
    }

    #[cfg(all(
        debug_assertions,
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    fn report_contention(&self) {
        if let Some(hook) = self
            .contention_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            hook();
        }
    }
}

pub(crate) struct MutationGuard {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    _namespace_lock: UnixNamespaceLock,
    #[cfg(windows)]
    _namespace_lock: quickthorn_platform::namespace_lock::NamespaceLock,
    #[cfg(debug_assertions)]
    _work_scope: MutationWorkScope,
}

pub(crate) struct SharedMutationGuard {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    _namespace_lock: UnixSharedNamespaceLock,
    #[cfg(windows)]
    _namespace_lock: quickthorn_platform::namespace_lock::SharedNamespaceLock,
    #[cfg(debug_assertions)]
    _work_scope: MutationWorkScope,
}

#[cfg(debug_assertions)]
thread_local! {
    static MUTATION_LOCK_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(debug_assertions)]
struct MutationWorkScope;

#[cfg(debug_assertions)]
impl MutationWorkScope {
    fn enter() -> Self {
        MUTATION_LOCK_DEPTH.with(|depth| depth.set(depth.get() + 1));
        Self
    }
}

#[cfg(debug_assertions)]
impl Drop for MutationWorkScope {
    fn drop(&mut self) {
        MUTATION_LOCK_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

#[cfg(debug_assertions)]
pub(crate) fn mutation_lock_is_held() -> bool {
    MUTATION_LOCK_DEPTH.with(|depth| depth.get() != 0)
}

#[cfg_attr(not(debug_assertions), allow(unused_variables))]
pub(crate) fn acquire_mutation_lock(lock: &RootMutationLock) -> Result<MutationGuard> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let namespace_lock = lock_local_namespace(lock)?;
    #[cfg(windows)]
    let namespace_lock = quickthorn_platform::namespace_lock::acquire(|| {
        #[cfg(debug_assertions)]
        lock.report_contention();
    })
    .map_err(|error| VfsError::Io {
        message: format!("cannot acquire Quickthorn local namespace lock: {error}"),
    })?;
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let _ = lock;
    Ok(MutationGuard {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        _namespace_lock: namespace_lock,
        #[cfg(windows)]
        _namespace_lock: namespace_lock,
        #[cfg(debug_assertions)]
        _work_scope: MutationWorkScope::enter(),
    })
}

/// The folders in which files are being renamed right now. NTFS lets one thread
/// at a time change a folder's names, and threads that queue for it make
/// renames ten to twenty times slower than one thread alone, so a second one
/// waits here. Different folders do not wait. Taken before the mutation lock.
#[cfg(windows)]
struct RenamingFolders([PathBuf; 2]);

#[cfg(windows)]
static RENAMING_FOLDERS: (Mutex<Vec<PathBuf>>, std::sync::Condvar) =
    (Mutex::new(Vec::new()), std::sync::Condvar::new());

#[cfg(windows)]
impl RenamingFolders {
    /// Wait until nobody renames in either folder, then take both at once.
    fn wait_for(source: &Path, dest: &Path) -> Self {
        let (busy, freed) = &RENAMING_FOLDERS;
        let mut busy = freed
            .wait_while(
                busy.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                |busy| busy.iter().any(|path| path == source || path == dest),
            )
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        busy.extend([source.to_path_buf(), dest.to_path_buf()]);
        Self([source.to_path_buf(), dest.to_path_buf()])
    }
}

#[cfg(windows)]
impl Drop for RenamingFolders {
    fn drop(&mut self) {
        let (busy, freed) = &RENAMING_FOLDERS;
        let mut busy = busy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for path in &self.0 {
            if let Some(at) = busy.iter().position(|taken| taken == path) {
                busy.swap_remove(at);
            }
        }
        freed.notify_all();
    }
}

#[cfg_attr(not(debug_assertions), allow(unused_variables))]
pub(crate) fn acquire_shared_mutation_lock(lock: &RootMutationLock) -> Result<SharedMutationGuard> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let namespace_lock = lock_local_namespace_shared(lock)?;
    #[cfg(windows)]
    let namespace_lock = quickthorn_platform::namespace_lock::acquire_shared(|| {
        #[cfg(debug_assertions)]
        lock.report_contention();
    })
    .map_err(|error| VfsError::Io {
        message: format!("cannot acquire shared Quickthorn local namespace lock: {error}"),
    })?;
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let _ = lock;
    Ok(SharedMutationGuard {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        _namespace_lock: namespace_lock,
        #[cfg(windows)]
        _namespace_lock: namespace_lock,
        #[cfg(debug_assertions)]
        _work_scope: MutationWorkScope::enter(),
    })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Default)]
struct UnixLockState {
    readers: usize,
    writer: bool,
    waiting_writers: usize,
    acquiring_os_shared: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct UnixCoordinator {
    state: Mutex<UnixLockState>,
    cvar: std::sync::Condvar,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unix_coordinator() -> &'static UnixCoordinator {
    static COORD: std::sync::OnceLock<UnixCoordinator> = std::sync::OnceLock::new();
    COORD.get_or_init(|| UnixCoordinator {
        state: Mutex::new(UnixLockState::default()),
        cvar: std::sync::Condvar::new(),
    })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct UnixNamespaceLock {
    anchor_fd: std::os::fd::RawFd,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for UnixNamespaceLock {
    fn drop(&mut self) {
        // SAFETY: `anchor_fd` is the process-wide cached `/` descriptor locked
        // exclusively when this guard was constructed.
        unsafe {
            let _ = libc::flock(self.anchor_fd, libc::LOCK_UN);
        }
        let coord = unix_coordinator();
        let mut state = coord
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.writer = false;
        coord.cvar.notify_all();
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct UnixSharedNamespaceLock {
    anchor_fd: std::os::fd::RawFd,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for UnixSharedNamespaceLock {
    fn drop(&mut self) {
        let coord = unix_coordinator();
        let mut state = coord
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.readers = state.readers.saturating_sub(1);
        if state.readers == 0 {
            // SAFETY: `anchor_fd` is the cached `/` descriptor locked shared.
            unsafe {
                let _ = libc::flock(self.anchor_fd, libc::LOCK_UN);
            }
            coord.cvar.notify_all();
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unix_namespace_anchor() -> Result<&'static fs::File> {
    static ANCHOR: std::sync::OnceLock<std::result::Result<fs::File, String>> =
        std::sync::OnceLock::new();
    match ANCHOR.get_or_init(|| {
        let anchor = fs::File::open("/").map_err(|err| err.to_string())?;
        let metadata = anchor.metadata().map_err(|err| err.to_string())?;
        if !metadata.is_dir() {
            return Err("Quickthorn local namespace lock anchor / is not a directory".to_owned());
        }
        Ok(anchor)
    }) {
        Ok(file) => Ok(file),
        Err(message) => Err(VfsError::Io {
            message: format!("cannot acquire Quickthorn local namespace lock on /: {message}"),
        }),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unix_flock_acquire(
    anchor_fd: std::os::fd::RawFd,
    op: libc::c_int,
    lock: &RootMutationLock,
    reported: &mut bool,
) -> Result<()> {
    #[cfg(not(debug_assertions))]
    let _ = (lock, reported);
    #[cfg(debug_assertions)]
    loop {
        // SAFETY: `anchor_fd` is a live process-wide directory descriptor.
        if unsafe { libc::flock(anchor_fd, op | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => {
                if !*reported {
                    *reported = true;
                    lock.report_contention();
                }
                break;
            }
            _ => return Err(namespace_lock_error(error)),
        }
    }
    loop {
        // SAFETY: `anchor_fd` is a live process-wide directory descriptor.
        if unsafe { libc::flock(anchor_fd, op) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(namespace_lock_error(error));
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn lock_local_namespace(lock: &RootMutationLock) -> Result<UnixNamespaceLock> {
    use std::os::fd::AsRawFd;

    let anchor_fd = unix_namespace_anchor()?.as_raw_fd();
    let coord = unix_coordinator();
    let mut reported = false;
    let mut state = coord
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.waiting_writers += 1;
    while state.writer || state.readers > 0 || state.acquiring_os_shared {
        if !reported {
            reported = true;
            drop(state);
            #[cfg(debug_assertions)]
            lock.report_contention();
            state = coord
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        }
        state = coord
            .cvar
            .wait(state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    state.waiting_writers -= 1;
    state.writer = true;
    drop(state);

    if let Err(err) = unix_flock_acquire(anchor_fd, libc::LOCK_EX, lock, &mut reported) {
        let mut state = coord
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.writer = false;
        coord.cvar.notify_all();
        return Err(err);
    }
    Ok(UnixNamespaceLock { anchor_fd })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn lock_local_namespace_shared(lock: &RootMutationLock) -> Result<UnixSharedNamespaceLock> {
    use std::os::fd::AsRawFd;

    let anchor_fd = unix_namespace_anchor()?.as_raw_fd();
    let coord = unix_coordinator();
    let mut reported = false;
    let mut state = coord
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        if state.writer || state.waiting_writers > 0 || state.acquiring_os_shared {
            if !reported && (state.writer || state.waiting_writers > 0) {
                reported = true;
                drop(state);
                #[cfg(debug_assertions)]
                lock.report_contention();
                state = coord
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            state = coord
                .cvar
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        }
        if state.readers > 0 {
            state.readers += 1;
            return Ok(UnixSharedNamespaceLock { anchor_fd });
        }
        state.acquiring_os_shared = true;
        drop(state);

        let acquired = unix_flock_acquire(anchor_fd, libc::LOCK_SH, lock, &mut reported);
        let mut state = coord
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.acquiring_os_shared = false;
        match acquired {
            Ok(()) => {
                state.readers = 1;
                coord.cvar.notify_all();
                return Ok(UnixSharedNamespaceLock { anchor_fd });
            }
            Err(err) => {
                coord.cvar.notify_all();
                return Err(err);
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn namespace_lock_error(error: io::Error) -> VfsError {
    VfsError::Io {
        message: format!("cannot acquire Quickthorn local namespace lock on /: {error}"),
    }
}

/// Owns a live `notify` watcher together with the provider's live-watcher
/// counter, so that "the watcher was released" and "the counter fell back to
/// zero" are the *same* event and cannot drift apart.
///
/// Deliberately an owning struct rather than two statements inside the
/// cleanup closure (`drop(watcher); counter.fetch_sub(..)`): the latter would
/// keep decrementing the counter even if the watcher itself were leaked,
/// which is precisely the regression this token exists to catch.
///
/// The decrement lives in a separate [`LiveToken`] field declared AFTER
/// `_watcher`, and that placement is the whole mechanism. Rust runs a type's
/// own `Drop::drop` *before* dropping its fields, so putting the
/// `fetch_sub` in `impl Drop for WatcherHandle` would decrement the counter
/// while the watcher was still alive — a zero counter would then prove
/// nothing about release. As two fields with no `Drop` impl on the outer
/// struct, fields drop in declaration order: `_watcher` (releasing its
/// inotify/kqueue/ReadDirectoryChangesW resources) first, then `LiveToken`.
/// A zero counter therefore means the watcher is already gone.
struct WatcherHandle {
    /// Held, never read — owning it is the entire point, and its `Drop` is
    /// what actually releases the OS-level watch. Underscore-prefixed so
    /// `dead_code` doesn't flag a field that exists purely for its lifetime.
    #[cfg(windows)]
    _watcher: WindowsDirWatcher,
    #[cfg(not(windows))]
    _watcher: Box<dyn Watcher + Send>,
    /// Declared last on purpose — see the struct docs.
    _liveness: LiveToken,
}

/// Decrements the provider's live-watcher count exactly once, when dropped.
struct LiveToken(Arc<AtomicUsize>);

impl Drop for LiveToken {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl LocalProvider {
    /// Create a provider rooted at `root`. Does not touch the filesystem
    /// and spawns nothing — the `stat` pool is sized here but only comes
    /// into existence when a listing stream is actually pulled.
    pub fn new(root: PathBuf) -> Self {
        let mutation_lock = Arc::new(RootMutationLock::new(root.clone()));
        Self {
            root,
            sync_prefix: None,
            stat_pool: PoolConfig::detect(),
            live_watchers: Arc::new(AtomicUsize::new(0)),
            mutation_lock,
            storage_tier: std::sync::OnceLock::new(),
        }
    }

    fn storage_tier(&self) -> quickthorn_platform::drives::StorageTier {
        *self
            .storage_tier
            .get_or_init(|| shared_drive_cache().storage_tier(&self.root))
    }

    /// Execute a native local fast copy reading from `source_provider` and
    /// staging/publishing under `self`, enforcing both roots' confinement.
    pub(crate) fn fast_copy_from_local(
        &self,
        source_provider: &LocalProvider,
        source: &VPath,
        dest: &VPath,
        opts: crate::provider::FastCopyOptions,
        on_segment: &mut dyn FnMut(crate::provider::FastCopyProgress) -> bool,
    ) -> Result<crate::provider::FastCopyReport> {
        if !self.capabilities().fast_copy || !source_provider.capabilities().fast_copy {
            return crate::provider::unsupported("fast_copy");
        }
        let source_bound = source_provider.bind_root()?;
        let source_os = source_bound.resolve(source)?;
        let dest_bound = self.bind_root()?;
        let dest_os = dest_bound.resolve(dest)?;
        self.fast_copy_resolved(
            &source_os,
            source,
            &dest_os,
            dest,
            &dest_bound,
            opts,
            on_segment,
        )
    }

    /// Batched small-file copy from another [`LocalProvider`] (or `self`) into
    /// `self`, amortizing root binding, parent resolution, ancestor geometry
    /// validation, and the shared mutation lock across contiguous siblings.
    pub(crate) fn copy_batch_from_local(
        &self,
        source_provider: &LocalProvider,
        items: &[CopyBatchItem<'_>],
        opts: CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Option<Vec<Option<Result<FastCopyReport>>>> {
        self.copy_batch_from_local_inner(
            source_provider,
            items,
            opts,
            stop_on_error,
            interrupted,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn copy_batch_from_local_verified(
        &self,
        source_provider: &LocalProvider,
        items: &[CopyBatchItem<'_>],
        opts: CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
        digest_bytes: &dyn Fn(&[u8]) -> [u8; 32],
        before_publish: crate::provider::VerifiedCopyBeforePublish<'_>,
    ) -> Option<Vec<Option<Result<FastCopyReport>>>> {
        self.copy_batch_from_local_inner(
            source_provider,
            items,
            opts,
            stop_on_error,
            interrupted,
            Some((digest_bytes, before_publish)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_batch_from_local_inner(
        &self,
        source_provider: &LocalProvider,
        items: &[CopyBatchItem<'_>],
        opts: CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
        mut verified: Option<crate::local_fast_copy::VerifiedBatchHooks<'_>>,
    ) -> Option<Vec<Option<Result<FastCopyReport>>>> {
        if !self.capabilities().fast_copy || !source_provider.capabilities().fast_copy {
            return None;
        }
        if items.is_empty() {
            return Some(Vec::new());
        }
        let Ok(source_bound) = source_provider.bind_root() else {
            return None;
        };
        let Ok(dest_bound) = self.bind_root() else {
            return None;
        };

        let mut outcomes: Vec<Option<Result<FastCopyReport>>> = vec![None; items.len()];
        let mut index = 0usize;
        while index < items.len() {
            if interrupted() {
                break;
            }
            let first = items[index];
            let (Some((_, src_parent_segs)), Some((_, dst_parent_segs))) = (
                first.source.segments().split_last(),
                first.dest.segments().split_last(),
            ) else {
                outcomes[index] = Some(Err(VfsError::FastCopyFallback {
                    message: "root copy deferred to per-item path".to_owned(),
                }));
                index += 1;
                continue;
            };
            let run_start = index;
            index += 1;
            while index < items.len() {
                let next = items[index];
                let same_parents = next
                    .source
                    .segments()
                    .split_last()
                    .is_some_and(|(_, segs)| segs == src_parent_segs)
                    && next
                        .dest
                        .segments()
                        .split_last()
                        .is_some_and(|(_, segs)| segs == dst_parent_segs);
                if same_parents {
                    index += 1;
                } else {
                    break;
                }
            }

            let src_parent_vpath = VPath::from_segments(src_parent_segs.to_vec());
            let dst_parent_vpath = VPath::from_segments(dst_parent_segs.to_vec());
            let (Ok(src_parent_os), Ok(dst_parent_os)) = (
                source_bound.resolve(&src_parent_vpath),
                dest_bound.resolve(&dst_parent_vpath),
            ) else {
                for slot in &mut outcomes[run_start..index] {
                    *slot = Some(Err(VfsError::FastCopyFallback {
                        message: "parent resolution deferred to per-item path".to_owned(),
                    }));
                }
                continue;
            };

            let mut resolved_indices: Vec<usize> = Vec::with_capacity(index - run_start);
            let mut siblings: Vec<crate::local_fast_copy::ResolvedCopySibling<'_>> =
                Vec::with_capacity(index - run_start);

            for (offset, item) in items[run_start..index].iter().enumerate() {
                let abs_idx = run_start + offset;
                let (Some((src_name, _)), Some((dst_name, _))) = (
                    item.source.segments().split_last(),
                    item.dest.segments().split_last(),
                ) else {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "missing leaf segment".to_owned(),
                    }));
                    continue;
                };
                let src_os = src_name.as_os_str();
                let dst_os = dst_name.as_os_str();
                if check_segment(src_os, item.source).is_err()
                    || check_segment(dst_os, item.dest).is_err()
                    || is_staging_name(src_os)
                    || is_staging_name(dst_os)
                {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "special filename deferred to per-item path".to_owned(),
                    }));
                    continue;
                }
                let src_joined = src_parent_os.join(src_os);
                let dst_joined = dst_parent_os.join(dst_os);
                if is_owned_internal_path(&src_joined) || is_owned_internal_path(&dst_joined) {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "internal path deferred to per-item path".to_owned(),
                    }));
                    continue;
                }
                let (Ok(source_os), Ok(dest_os)) =
                    (resolve_fs_path(src_joined), resolve_fs_path(dst_joined))
                else {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "path normalization deferred to per-item path".to_owned(),
                    }));
                    continue;
                };
                resolved_indices.push(abs_idx);
                siblings.push(crate::local_fast_copy::ResolvedCopySibling {
                    source_os,
                    dest_os,
                    dest_vpath: item.dest,
                    staging_tag: item.staging_tag,
                });
            }

            if siblings.is_empty() {
                continue;
            }

            let run_outcomes = match verified.as_mut() {
                Some((digest_fn, before_publish)) => {
                    let mut mapped_before_publish = |entries: &[(usize, u64, [u8; 32])]| {
                        let remapped: Vec<(usize, u64, [u8; 32])> = entries
                            .iter()
                            .filter_map(|&(sib_idx, bytes, digest)| {
                                resolved_indices
                                    .get(sib_idx)
                                    .map(|&abs_idx| (abs_idx, bytes, digest))
                            })
                            .collect();
                        before_publish(&remapped)
                    };
                    crate::local_fast_copy::fast_copy_batch_siblings_verified(
                        &src_parent_os,
                        &dst_parent_os,
                        &siblings,
                        opts,
                        &self.mutation_lock,
                        &dest_bound,
                        stop_on_error,
                        interrupted,
                        (*digest_fn, &mut mapped_before_publish),
                    )
                }
                None => crate::local_fast_copy::fast_copy_batch_siblings(
                    &src_parent_os,
                    &dst_parent_os,
                    &siblings,
                    opts,
                    &self.mutation_lock,
                    &dest_bound,
                    stop_on_error,
                    interrupted,
                ),
            };
            let mut stopped = false;
            for (abs_idx, outcome) in resolved_indices.into_iter().zip(run_outcomes) {
                if outcome.is_none()
                    || (stop_on_error
                        && matches!(&outcome, Some(Err(err)) if !matches!(err, VfsError::FastCopyFallback { .. })))
                {
                    stopped = true;
                }
                outcomes[abs_idx] = outcome;
            }
            if stopped {
                break;
            }
        }

        Some(outcomes)
    }

    #[allow(clippy::too_many_arguments)]
    fn fast_copy_resolved(
        &self,
        source_os: &Path,
        source: &VPath,
        dest_os: &Path,
        dest: &VPath,
        dest_bound: &BoundRoot,
        opts: crate::provider::FastCopyOptions,
        on_segment: &mut dyn FnMut(crate::provider::FastCopyProgress) -> bool,
    ) -> Result<crate::provider::FastCopyReport> {
        if dest.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot fast-copy over the provider root".to_owned(),
            });
        }
        let prechecks = crate::local_write::prechecks_before_acting(opts.no_replace);
        if prechecks {
            // Source must be a readable file (not a directory).
            #[cfg(test)]
            crate::local_write::record_precheck(crate::local_write::PrecheckTestEvent::Source);
            let src_meta =
                fs::symlink_metadata(source_os).map_err(|err| map_io_error(&err, source))?;
            if src_meta.is_dir() {
                return Err(VfsError::IsADirectory {
                    path: source.display(),
                });
            }
        }
        let copied = crate::local_fast_copy::fast_copy_local(
            source_os,
            dest_os,
            dest,
            &opts,
            &self.mutation_lock,
            dest_bound,
            on_segment,
        );
        if prechecks {
            return copied;
        }
        copied.map_err(|err| type_unchecked_copy_failure(err, source, source_os, dest_os))
    }

    /// How many `notify` watchers created by [`Self::watch`] are still
    /// alive. See [`Self::live_watchers`](struct field docs) for why this
    /// exists; test-only, hence `#[cfg(test)]`.
    #[cfg(test)]
    pub(crate) fn live_watcher_count(&self) -> usize {
        self.live_watchers.load(Ordering::Acquire)
    }

    /// Override how many threads [`Self::list`] fans per-entry metadata
    /// resolution across (default: available parallelism, capped — see
    /// `PoolConfig::detect`).
    ///
    /// Exists so tests can pin the geometry instead of inheriting whatever
    /// the host machine reports; `1` gives fully serial behaviour, which is
    /// the useful control case. `0` is normalised to `1`.
    pub fn with_stat_workers(mut self, workers: usize) -> Self {
        self.stat_pool = PoolConfig::with_workers(workers);
        self
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn capture_mutation_proof_with_test_hook(
        &self,
        path: &VPath,
        hook: &mut dyn FnMut(),
    ) -> Result<MutationProof> {
        let bound_root = self.bind_strong_path(path, "capture_mutation_proof", false, false)?;
        let real = bound_root.resolve(path)?;
        let proof = crate::local_undo::capture_mutation_proof_with_test_hook(&real, path, hook)?;
        bound_root.require_strong_path(path, "capture_mutation_proof", false)?;
        Ok(proof)
    }

    /// Native ownership reads on this thread; explicit handoff regressions
    /// use this to prove projection never probes internal-looking filenames.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn ownership_probe_test_count() -> usize {
        crate::local_undo::ownership_probe_test_count()
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn reset_proof_io_test_counts() {
        crate::local_undo::reset_proof_io_test_counts();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn proof_io_test_counts() -> (usize, usize) {
        crate::local_undo::proof_io_test_counts()
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn reset_backup_fingerprint_test_count() {
        crate::local_undo::reset_backup_fingerprint_test_count();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn backup_fingerprint_test_count() -> usize {
        crate::local_undo::backup_fingerprint_test_count()
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn reset_lock_held_work_test_counts() {
        crate::local_undo::reset_lock_held_work_test_counts();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn lock_held_work_test_counts() -> (usize, usize, usize) {
        crate::local_undo::lock_held_work_test_counts()
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn reset_recursive_work_test_count() {
        crate::local_undo::reset_recursive_work_test_count();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn recursive_work_test_count() -> usize {
        crate::local_undo::recursive_work_test_count()
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn reset_recovery_directory_visits() {
        crate::local_undo::reset_recovery_directory_visits();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn recovery_directory_visits() -> usize {
        crate::local_undo::recovery_directory_visits()
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_recovery_budget_for_test(budget: Option<usize>) {
        crate::local_undo::set_recovery_budget_override(budget);
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_post_publish_test_hook(hook: Option<Box<dyn FnMut()>>) {
        crate::local_write::set_post_publish_test_hook(hook);
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn delete_if_proof_matches_with_test_hook(
        &self,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
        tag: &UndoBackupTag,
        hook: &mut dyn FnMut(),
    ) -> Result<GuardedDeleteOutcome> {
        let bound_root = self.bind_strong_path(path, "delete_if_proof_matches", false, false)?;
        if mode == DeleteMode::Recursive {
            return Err(VfsError::Unsupported {
                op: "delete_if_proof_matches_recursive",
            });
        }
        if path.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot delete the provider root".to_owned(),
            });
        }
        self.delete_if_proof_matches_prevalidated(&bound_root, path, mode, proof, tag, hook)
    }

    #[cfg(all(debug_assertions, any(target_os = "linux", windows)))]
    #[doc(hidden)]
    pub fn relocate_if_identity_matches_with_test_hook(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        guard_tag: &UndoBackupTag,
        hook: &mut dyn FnMut(u8) -> Result<()>,
    ) -> Result<GuardedRelocationOutcome> {
        self.relocate_if_identity_matches_impl(from, to, identity, guard_tag, hook)
    }

    #[cfg(any(target_os = "linux", windows))]
    fn relocate_if_identity_matches_impl(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        guard_tag: &UndoBackupTag,
        hook: &mut (impl FnMut(u8) -> Result<()> + ?Sized),
    ) -> Result<GuardedRelocationOutcome> {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        if identity.starts_with(unix_folder_relocation::NATIVE_DIRECTORY_PREFIX) {
            let _guard = self.lock_mutations()?;
            return unix_folder_relocation::relocate(
                &self.resolve(from)?,
                &self.resolve(to)?,
                identity,
                guard_tag,
                None,
                hook,
            );
        }
        let bound_root =
            self.bind_strong_path(from, "relocate_if_identity_matches", false, false)?;
        bound_root.require_strong_path(to, "relocate_if_identity_matches", false)?;
        if from.segments().is_empty() || to.segments().is_empty() || is_descendant(from, to) {
            return Err(VfsError::InvalidInput {
                message: format!("cannot relocate {} to {}", from.display(), to.display()),
            });
        }
        let _guard = self.lock_mutations()?;
        bound_root.revalidate()?;
        hook(RELOCATE_BEFORE_QUARANTINE)?;
        bound_root.require_strong_path(from, "relocate_if_identity_matches", false)?;
        bound_root.require_strong_path(to, "relocate_if_identity_matches", false)?;
        let real_from = bound_root.resolve(from)?;
        let real_to = bound_root.resolve(to)?;
        let parent = real_from.parent().ok_or_else(|| VfsError::InvalidInput {
            message: format!("{} has no parent directory", from.display()),
        })?;
        let quarantine = parent.join(format!(
            ".quickthorn-staging.relocation.{}",
            guard_tag.as_str()
        ));
        quickthorn_platform::rename_no_replace(&real_from, &quarantine).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                VfsError::AlreadyExists {
                    path: from.display(),
                }
            } else {
                map_io_error(&error, from)
            }
        })?;

        if let Err(error) = hook(RELOCATE_AFTER_QUARANTINE) {
            return Err(self.rollback_relocation_quarantine(
                &quarantine,
                &real_from,
                from,
                guard_tag,
                error,
            ));
        }
        let matches = match current_relocation_identity(&quarantine, from) {
            Ok(current) => current.is_some_and(|current| same_relocated_entry(&current, identity)),
            Err(error) => {
                return Err(self.rollback_relocation_quarantine(
                    &quarantine,
                    &real_from,
                    from,
                    guard_tag,
                    error,
                ));
            }
        };
        if !matches {
            return match quickthorn_platform::rename_no_replace(&quarantine, &real_from) {
                Ok(()) => Ok(GuardedRelocationOutcome::Stale),
                Err(error) => Err(VfsError::Other {
                    message: format!(
                        "relocation identity mismatch for {}; recovery remains under exact guard tag {} ({error})",
                        from.display(),
                        guard_tag
                    ),
                }),
            };
        }
        if let Err(error) = hook(RELOCATE_BEFORE_PUBLISH) {
            return Err(self.rollback_relocation_quarantine(
                &quarantine,
                &real_from,
                from,
                guard_tag,
                error,
            ));
        }
        match quickthorn_platform::rename_no_replace(&quarantine, &real_to) {
            Ok(()) => Ok(GuardedRelocationOutcome::Relocated),
            Err(error) => {
                let mapped = if error.kind() == io::ErrorKind::AlreadyExists {
                    VfsError::AlreadyExists { path: to.display() }
                } else if error.kind() == io::ErrorKind::CrossesDevices {
                    VfsError::CrossDevice {
                        from: from.display(),
                        to: to.display(),
                    }
                } else {
                    map_io_error(&error, from)
                };
                Err(self.rollback_relocation_quarantine(
                    &quarantine,
                    &real_from,
                    from,
                    guard_tag,
                    mapped,
                ))
            }
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn rollback_relocation_quarantine(
        &self,
        quarantine: &Path,
        real_from: &Path,
        from: &VPath,
        guard_tag: &UndoBackupTag,
        original: VfsError,
    ) -> VfsError {
        match quickthorn_platform::rename_no_replace(quarantine, real_from) {
            Ok(()) => original,
            Err(rollback) => VfsError::Other {
                message: format!(
                    "guarded relocation of {} failed ({original}); rollback was blocked and the exact entry remains under guard tag {} ({rollback})",
                    from.display(),
                    guard_tag
                ),
            },
        }
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn stash_undo_backup_with_test_hook(
        &self,
        dest: &VPath,
        tag: &UndoBackupTag,
        hook: &mut dyn FnMut(),
    ) -> Result<()> {
        let bound_root = self.bind_strong_path(dest, "stash_undo_backup", true, false)?;
        let mut no_lock_hook = || {};
        self.stash_backup_prevalidated(&bound_root, dest, tag, &mut no_lock_hook, hook)
            .map(|_| ())
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn stash_undo_backup_with_lock_test_hook(
        &self,
        dest: &VPath,
        tag: &UndoBackupTag,
        hook: &mut dyn FnMut(),
    ) -> Result<()> {
        let bound_root = self.bind_strong_path(dest, "stash_undo_backup", true, false)?;
        let mut no_post_move_hook = || {};
        self.stash_backup_prevalidated(&bound_root, dest, tag, hook, &mut no_post_move_hook)
            .map(|_| ())
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn discard_undo_backup_with_quarantine_test_hook(
        &self,
        dest: &VPath,
        tag: &UndoBackupTag,
        hook: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let bound_root = self.bind_strong_path(dest, "discard_undo_backup", true, true)?;
        let mut no_validation_hook = || {};
        let mut checkpoint_hook = |checkpoint| {
            if checkpoint == DISCARD_AFTER_BACKUP_QUARANTINE {
                hook()
            } else {
                Ok(())
            }
        };
        self.discard_backup_prevalidated_with_hook(
            &bound_root,
            dest,
            tag,
            &mut no_validation_hook,
            &mut checkpoint_hook,
        )
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn restore_undo_backup_with_validation_test_hook(
        &self,
        dest: &VPath,
        tag: &UndoBackupTag,
        hook: &mut dyn FnMut(),
    ) -> Result<()> {
        let bound_root = self.bind_strong_path(dest, "restore_undo_backup", true, true)?;
        self.restore_backup_prevalidated_with_hook(&bound_root, dest, tag, hook)
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn discard_undo_backup_with_validation_test_hook(
        &self,
        dest: &VPath,
        tag: &UndoBackupTag,
        hook: &mut dyn FnMut(),
    ) -> Result<()> {
        let bound_root = self.bind_strong_path(dest, "discard_undo_backup", true, true)?;
        let mut no_checkpoint_hook = |_| Ok(());
        self.discard_backup_prevalidated_with_hook(
            &bound_root,
            dest,
            tag,
            hook,
            &mut no_checkpoint_hook,
        )
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn discard_undo_backup_with_checkpoint_test_hook(
        &self,
        dest: &VPath,
        tag: &UndoBackupTag,
        hook: &mut dyn FnMut(u8) -> Result<()>,
    ) -> Result<()> {
        let bound_root = self.bind_strong_path(dest, "discard_undo_backup", true, true)?;
        let mut no_validation_hook = || {};
        self.discard_backup_prevalidated_with_hook(
            &bound_root,
            dest,
            tag,
            &mut no_validation_hook,
            hook,
        )
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_mutation_lock_contention_hook(&self, hook: Option<Box<dyn FnMut() + Send>>) {
        self.mutation_lock.set_contention_hook(hook);
    }

    /// Create the folder at `path` and read its proof from the handle that
    /// created it, instead of opening it and each folder above it again.
    ///
    /// `None`: nothing was created, and [`VfsProvider::mkdir`] has to say why.
    /// `Some(None)`: it was created, but this cannot prove it.
    #[cfg(windows)]
    fn create_folder_open(&self, path: &VPath) -> Option<Option<MutationProof>> {
        let _guard = self.lock_mutations_shared().ok()?;
        let bound_root = self.bind_root().ok()?;
        let real = bound_root.resolve(path).ok()?;
        let parent = quickthorn_platform::locked_file::Folder::open(real.parent()?).ok()?;
        let folder = parent.create_folder(real.file_name()?).ok()?;
        let provable = self.capabilities().strong_mutation_proof
            && bound_root.ntfs
            && quickthorn_platform::fs_no_follow::opened_in_place(&folder, &real);
        Some(
            provable
                .then(|| {
                    crate::local_undo::new_folder_proof(
                        &folder,
                        bound_root.accepted_directory.device,
                    )
                })
                .flatten(),
        )
    }

    fn lock_mutations(&self) -> Result<MutationGuard> {
        acquire_mutation_lock(&self.mutation_lock)
    }

    fn lock_mutations_shared(&self) -> Result<SharedMutationGuard> {
        acquire_shared_mutation_lock(&self.mutation_lock)
    }

    fn bind_root(&self) -> Result<BoundRoot> {
        let mut root = BoundRoot::open(&self.root)?;
        root.sync_prefix = self.sync_prefix.clone();
        Ok(root)
    }

    fn bind_strong_path(
        &self,
        path: &VPath,
        op: &'static str,
        needs_backup: bool,
        allow_missing: bool,
    ) -> Result<BoundRoot> {
        let capabilities = self.capabilities();
        if if needs_backup {
            !capabilities.undo_backup
        } else {
            !capabilities.strong_mutation_proof
        } {
            return Err(VfsError::Unsupported { op });
        }
        let bound_root = self.bind_root()?;
        bound_root.require_strong_path(path, op, allow_missing)?;
        Ok(bound_root)
    }

    fn prepare_stash(
        &self,
        real: &Path,
        dest: &VPath,
        tag: &UndoBackupTag,
    ) -> Result<PreparedStash> {
        let paths = backup_paths(real, dest, tag)?;
        let destination_metadata = match fs::symlink_metadata(real) {
            Ok(metadata) => Some(metadata),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(map_io_error(&err, dest)),
        };
        let backup_exists = match fs::symlink_metadata(&paths.backup) {
            Ok(_) => true,
            Err(err) if err.kind() == io::ErrorKind::NotFound => false,
            Err(err) => return Err(map_io_error(&err, dest)),
        };
        if backup_exists {
            if destination_metadata.is_none() {
                if let Some(marker) = valid_marker_content(&paths, dest) {
                    return Ok(PreparedStash::Replay { paths, marker });
                }
            }
            return Err(VfsError::AlreadyExists {
                path: dest.display(),
            });
        }
        let Some(destination_metadata) = destination_metadata else {
            return Err(VfsError::NotFound {
                path: dest.display(),
            });
        };
        if destination_metadata.is_dir() && contains_owned_backup(real, dest)? {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "cannot stash {} while it contains a private undo backup",
                    dest.display()
                ),
            });
        }
        let fingerprint = capture_marker_fingerprint(real, dest)?;
        let source_identity = cheap_entry_identity(real).ok_or(VfsError::Unsupported {
            op: "stash_undo_backup",
        })?;
        Ok(PreparedStash::Fresh {
            paths,
            fingerprint,
            source_identity,
        })
    }

    fn commit_prepared_stash_locked(
        &self,
        real: &Path,
        dest: &VPath,
        prepared: &PreparedStash,
    ) -> Result<Option<MarkerPublication>> {
        match prepared {
            PreparedStash::Replay { paths, marker } => {
                if fs::symlink_metadata(real).is_ok()
                    || !validated_marker_is_unchanged(paths, marker)
                {
                    return Err(VfsError::InvalidInput {
                        message: format!(
                            "{} changed after its undo backup was validated",
                            dest.display()
                        ),
                    });
                }
                Ok(None)
            }
            PreparedStash::Fresh {
                paths,
                fingerprint,
                source_identity,
            } => {
                if cheap_entry_identity(real) != Some(*source_identity) {
                    return Err(VfsError::InvalidInput {
                        message: format!(
                            "{} changed before Quickthorn could keep a copy for Undo",
                            dest.display()
                        ),
                    });
                }
                match fs::symlink_metadata(&paths.backup) {
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Ok(_) => {
                        return Err(VfsError::AlreadyExists {
                            path: dest.display(),
                        })
                    }
                    Err(err) => return Err(map_io_error(&err, dest)),
                }
                let marker = create_or_validate_marker(paths, dest, fingerprint, source_identity)?;
                if let Err(err) = quickthorn_platform::rename_no_replace(real, &paths.backup) {
                    if marker.created {
                        let _ = remove_marker_if_unchanged(&paths.marker, dest, &marker.content);
                    }
                    return Err(map_io_error(&err, dest));
                }
                if cheap_entry_identity(&paths.backup) != Some(*source_identity) {
                    let _ = quickthorn_platform::rename_no_replace(&paths.backup, real);
                    let _ = remove_marker_if_unchanged(&paths.marker, dest, &marker.content);
                    return Err(VfsError::InvalidInput {
                        message: format!(
                            "{} changed while Quickthorn was replacing or removing it",
                            dest.display()
                        ),
                    });
                }
                Ok(Some(marker))
            }
        }
    }

    /// Set plain files aside through handles that hold them, without waiting for
    /// the disk to store their markers. The caller has the exact ownership on
    /// disk already, which is enough to write a lost marker again
    /// ([`Self::locate_backup_locked`]). Returns which files are aside; the
    /// others are as they were, for [`Self::stash_undo_backup`] to handle or to
    /// explain.
    #[cfg(windows)]
    fn stash_files_together(&self, entries: &[(&VPath, &UndoBackupTag)]) -> Option<Vec<bool>> {
        let bound_root = self
            .bind_root()
            .ok()
            .filter(|root| root.ntfs && self.capabilities().undo_backup)?;
        let folder = |dest: &VPath| {
            let (_, folder) = dest.segments().split_last()?;
            Some(folder.to_vec())
        };
        let mut aside = Vec::with_capacity(entries.len());
        for entries in entries.chunk_by(|(a, _), (b, _)| folder(a) == folder(b)) {
            aside.extend(
                self.stash_in_folder(&bound_root, entries)
                    .unwrap_or_else(|| vec![false; entries.len()]),
            );
        }
        Some(aside)
    }

    /// [`Self::stash_files_together`] for files in one folder.
    #[cfg(windows)]
    fn stash_in_folder(
        &self,
        bound_root: &BoundRoot,
        entries: &[(&VPath, &UndoBackupTag)],
    ) -> Option<Vec<bool>> {
        use crate::local_undo::StashedFile;

        let (first, _) = entries.first()?;
        let real = bound_root.resolve(first).ok()?;
        let _folder = RenamingFolders::wait_for(real.parent()?, real.parent()?);
        let _guard = self.lock_mutations_shared().ok()?;
        bound_root.revalidate().ok()?;
        if !bound_root.strong_path_supported(first) {
            return None;
        }
        let parent = physical_parent_identity(&real)?;
        let files: Vec<Option<StashedFile>> = entries
            .iter()
            .map(|(dest, tag)| {
                let real = bound_root.resolve(dest).ok()?;
                StashedFile::mark(&real, dest, tag, parent)
            })
            .collect();
        Some(
            files
                .into_iter()
                .map(|file| file.is_some_and(StashedFile::set_aside))
                .collect(),
        )
    }

    fn rollback_changed_stash(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        paths: &BackupPaths,
        marker: &MarkerPublication,
        observed_identity: Option<[u8; 44]>,
    ) -> Result<()> {
        let _guard = self.lock_mutations()?;
        bound_root.revalidate()?;
        bound_root.require_strong_path(dest, "stash_undo_backup", false)?;
        let real = bound_root.resolve(dest)?;
        if cheap_entry_identity(&paths.backup) != observed_identity
            || !fs::read(&paths.marker).is_ok_and(|actual| actual == marker.content)
        {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "{} changed again while its undo backup was being checked",
                    dest.display()
                ),
            });
        }
        match quickthorn_platform::rename_no_replace(&paths.backup, &real) {
            Ok(()) => remove_marker_if_unchanged(&paths.marker, dest, &marker.content),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                remove_marker_if_unchanged(&paths.marker, dest, &marker.content)?;
                Err(VfsError::Other {
                    message: format!(
                        "cannot restore changed stash for {} because the destination is occupied; recovery is preserved at {}",
                        dest.display(),
                        paths.backup.display()
                    ),
                })
            }
            Err(err) => Err(map_io_error(&err, dest)),
        }
    }

    fn stash_backup_prevalidated(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        tag: &UndoBackupTag,
        lock_hook: &mut (impl FnMut() + ?Sized),
        post_move_hook: &mut (impl FnMut() + ?Sized),
    ) -> Result<BackupPaths> {
        let real = bound_root.resolve(dest)?;
        let prepared = self.prepare_stash(&real, dest, tag)?;
        let marker = {
            let _guard = self.lock_mutations()?;
            bound_root.revalidate()?;
            lock_hook();
            bound_root.require_strong_path(dest, "stash_undo_backup", false)?;
            let current_real = bound_root.resolve(dest)?;
            self.commit_prepared_stash_locked(&current_real, dest, &prepared)?
        };
        let paths = match &prepared {
            PreparedStash::Replay { paths, .. } | PreparedStash::Fresh { paths, .. } => paths,
        };
        let Some(marker) = marker else {
            return backup_paths(&real, dest, tag);
        };
        post_move_hook();
        if valid_marker_content(paths, dest).is_some() {
            return backup_paths(&real, dest, tag);
        }
        let observed_identity = cheap_entry_identity(&paths.backup);
        self.rollback_changed_stash(bound_root, dest, paths, &marker, observed_identity)?;
        Err(VfsError::InvalidInput {
            message: format!(
                "{} changed while it was moved into its undo backup",
                dest.display()
            ),
        })
    }

    fn restore_backup_prevalidated(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        tag: &UndoBackupTag,
    ) -> Result<()> {
        let mut no_hook = || {};
        self.restore_backup_prevalidated_with_hook(bound_root, dest, tag, &mut no_hook)
    }

    fn restore_backup_prevalidated_with_hook(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        tag: &UndoBackupTag,
        validation_hook: &mut (impl FnMut() + ?Sized),
    ) -> Result<()> {
        let _guard = self.lock_mutations()?;
        bound_root.revalidate()?;
        validation_hook();
        bound_root.require_strong_path(dest, "restore_undo_backup", true)?;
        let Some(located) = self.locate_backup_locked(bound_root, dest, tag)? else {
            return Err(VfsError::NotFound {
                path: dest.display(),
            });
        };
        let DiscardPosition::Original(marker) = located.position else {
            return Err(VfsError::InvalidInput {
                message: format!("{} has a discard in progress", dest.display()),
            });
        };
        let real = bound_root.resolve(dest)?;
        if physical_parent_identity(&real) != marker_parent_identity(&marker) {
            return Err(VfsError::NotFound {
                path: dest.display(),
            });
        }
        quickthorn_platform::rename_no_replace(&located.original.backup, &real)
            .map_err(|err| map_io_error(&err, dest))?;
        remove_marker_if_unchanged(&located.original.marker, dest, &marker.content)
    }

    fn locate_backup_locked(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        tag: &UndoBackupTag,
    ) -> Result<Option<LocatedBackup>> {
        let logical_real = bound_root.resolve(dest)?;
        let logical = backup_paths(&logical_real, dest, tag)?;
        let logical_quarantine = discard_quarantine_paths(&logical)?;
        let original_name = logical
            .marker
            .file_name()
            .ok_or_else(|| VfsError::InvalidInput {
                message: "undo marker has no basename".to_owned(),
            })?;
        let quarantine_name =
            logical_quarantine
                .marker
                .file_name()
                .ok_or_else(|| VfsError::InvalidInput {
                    message: "undo quarantine marker has no basename".to_owned(),
                })?;
        crate::local_undo::rewrite_lost_marker(&logical, dest);
        if crate::local_undo::remove_orphaned_marker(&logical, &logical_quarantine.backup, dest) {
            return Ok(None);
        }
        let mut direct = Vec::new();
        for marker in [&logical.marker, &logical_quarantine.marker] {
            if path_exists(marker, dest)? {
                if let Some(candidate) =
                    self.located_candidate_at(&logical, marker, original_name, dest)?
                {
                    direct.push(candidate);
                }
            }
        }
        match direct.len() {
            1 => return Ok(direct.pop()),
            2.. => {
                return Err(VfsError::InvalidInput {
                    message: format!("ambiguous direct undo ownership for {}", dest.display()),
                })
            }
            _ => {}
        }

        #[cfg(debug_assertions)]
        crate::local_undo::record_recursive_work();
        let mut matches = self.collect_recovery_candidates(
            bound_root,
            dest,
            &logical,
            original_name,
            quarantine_name,
        )?;
        match matches.len() {
            0 => Ok(None),
            1 => Ok(matches.pop()),
            _ => Err(VfsError::InvalidInput {
                message: format!("ambiguous undo ownership for {}", dest.display()),
            }),
        }
    }

    fn located_candidate_at(
        &self,
        logical: &BackupPaths,
        marker_path: &Path,
        original_name: &OsStr,
        dest: &VPath,
    ) -> Result<Option<LocatedBackup>> {
        let Some(parent) = marker_path.parent() else {
            return Ok(None);
        };
        let original = BackupPaths {
            backup: parent.join(logical.backup.file_name().unwrap_or_default()),
            marker: parent.join(original_name),
        };
        let quarantine = discard_quarantine_paths(&original)?;
        let original_exists = path_exists(&original.backup, dest)?;
        let quarantine_exists = path_exists(&quarantine.backup, dest)?;
        let marker_is_original = marker_path.file_name() == Some(original_name);
        let position = if marker_is_original {
            if original_exists && !quarantine_exists {
                valid_marker_content_at(logical, &original.backup, &original.marker, dest)
                    .map(DiscardPosition::Original)
            } else if !original_exists && quarantine_exists {
                valid_marker_content_at(logical, &quarantine.backup, &original.marker, dest)
                    .map(DiscardPosition::BackupQuarantined)
            } else {
                None
            }
        } else if let Some(cleanup) =
            valid_cleanup_marker(logical, &quarantine.backup, &quarantine.marker, dest)
        {
            Some(DiscardPosition::Cleanup(cleanup))
        } else if quarantine_exists {
            valid_marker_content_at(logical, &quarantine.backup, &quarantine.marker, dest)
                .map(DiscardPosition::Quarantined)
        } else {
            None
        };
        Ok(position.map(|position| LocatedBackup {
            original,
            quarantine,
            position,
            #[cfg(target_os = "linux")]
            _recovery_anchor: None,
        }))
    }

    #[cfg(target_os = "linux")]
    fn collect_recovery_candidates(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        logical: &BackupPaths,
        original_name: &OsStr,
        quarantine_name: &OsStr,
    ) -> Result<Vec<LocatedBackup>> {
        use std::collections::HashSet;
        use std::os::unix::fs::MetadataExt;

        let mut roots = Vec::new();
        add_recovery_root(&mut roots, &bound_root.resolve(&VPath::root())?, dest)?;

        let mut prefix = bound_root.resolve(&VPath::root())?;
        for segment in dest
            .segments()
            .iter()
            .take(dest.segments().len().saturating_sub(1))
        {
            prefix.push(segment.as_os_str());
            match fs::symlink_metadata(&prefix) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    add_recovery_root(&mut roots, &prefix, dest)?;
                }
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => break,
                Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                Err(err) => return Err(map_io_error(&err, dest)),
            }
        }

        let mut budget = {
            #[cfg(debug_assertions)]
            {
                crate::local_undo::recovery_budget_override().unwrap_or(RECOVERY_SCAN_BUDGET)
            }
            #[cfg(not(debug_assertions))]
            {
                RECOVERY_SCAN_BUDGET
            }
        };
        let mut visited = HashSet::new();
        let mut physical_candidates = HashSet::new();
        let mut matches = Vec::new();
        for root in &roots {
            let mut stack = vec![root.path.clone()];
            while let Some(directory) = stack.pop() {
                consume_recovery_budget(&mut budget, dest)?;
                let metadata = fs::metadata(&directory).map_err(|err| map_io_error(&err, dest))?;
                if metadata.dev() != root.device
                    || !visited.insert((metadata.dev(), metadata.ino()))
                {
                    continue;
                }
                #[cfg(debug_assertions)]
                crate::local_undo::record_recovery_directory_visit();
                let entries = fs::read_dir(&directory).map_err(|err| map_io_error(&err, dest))?;
                for entry in entries {
                    consume_recovery_budget(&mut budget, dest)?;
                    let entry = entry.map_err(|err| map_io_error(&err, dest))?;
                    let path = entry.path();
                    let metadata =
                        fs::symlink_metadata(&path).map_err(|err| map_io_error(&err, dest))?;
                    if metadata.is_dir() {
                        if metadata.dev() == root.device {
                            stack.push(path);
                        }
                        continue;
                    }
                    if entry.file_name() != original_name && entry.file_name() != quarantine_name {
                        continue;
                    }
                    if let Some(mut candidate) =
                        self.located_candidate_at(logical, &path, original_name, dest)?
                    {
                        let key = physical_candidate_key(&candidate, dest)?;
                        if physical_candidates.insert(key) {
                            candidate._recovery_anchor = Some(Arc::clone(&root.descriptor));
                            matches.push(candidate);
                        }
                    }
                }
            }
        }
        Ok(matches)
    }

    /// Windows recovery: the backup was not where its destination says, so
    /// look for its exact marker anywhere under the bound root, on the root's
    /// volume, never through a junction or link, within the same budget as
    /// Linux. Physical entries are de-duplicated by volume serial + file ID.
    #[cfg(windows)]
    fn collect_recovery_candidates(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        logical: &BackupPaths,
        original_name: &OsStr,
        quarantine_name: &OsStr,
    ) -> Result<Vec<LocatedBackup>> {
        use std::collections::HashSet;

        let root = bound_root.resolve(&VPath::root())?;
        let device = bound_root.accepted_directory.device;
        let mut budget = {
            #[cfg(debug_assertions)]
            {
                crate::local_undo::recovery_budget_override().unwrap_or(RECOVERY_SCAN_BUDGET)
            }
            #[cfg(not(debug_assertions))]
            {
                RECOVERY_SCAN_BUDGET
            }
        };
        let mut visited = HashSet::new();
        let mut physical_candidates = HashSet::new();
        let mut matches = Vec::new();
        let mut stack = vec![root];
        while let Some(directory) = stack.pop() {
            consume_recovery_budget(&mut budget, dest)?;
            let Some((dir_device, dir_inode, dir_mode)) =
                crate::local_undo::observe_identity(&directory)
                    .map_err(|err| map_io_error(&err, dest))?
            else {
                continue;
            };
            if dir_device != device
                || !windows_plain_directory(dir_mode)
                || !visited.insert((dir_device, dir_inode))
            {
                continue;
            }
            #[cfg(debug_assertions)]
            crate::local_undo::record_recovery_directory_visit();
            let entries = fs::read_dir(&directory).map_err(|err| map_io_error(&err, dest))?;
            for entry in entries {
                consume_recovery_budget(&mut budget, dest)?;
                let entry = entry.map_err(|err| map_io_error(&err, dest))?;
                let path = entry.path();
                let file_type = entry.file_type().map_err(|err| map_io_error(&err, dest))?;
                if file_type.is_dir() {
                    stack.push(path);
                    continue;
                }
                if entry.file_name() != original_name && entry.file_name() != quarantine_name {
                    continue;
                }
                if let Some(candidate) =
                    self.located_candidate_at(logical, &path, original_name, dest)?
                {
                    let key = physical_candidate_key(&candidate, dest)?;
                    if physical_candidates.insert(key) {
                        matches.push(candidate);
                    }
                }
            }
        }
        Ok(matches)
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn collect_recovery_candidates(
        &self,
        _bound_root: &BoundRoot,
        _dest: &VPath,
        _logical: &BackupPaths,
        _original_name: &OsStr,
        _quarantine_name: &OsStr,
    ) -> Result<Vec<LocatedBackup>> {
        Err(VfsError::Unsupported {
            op: "local_undo_recovery",
        })
    }

    fn discard_backup_prevalidated(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        tag: &UndoBackupTag,
    ) -> Result<()> {
        let mut no_validation_hook = || {};
        let mut no_hook = |_| Ok(());
        self.discard_backup_prevalidated_with_hook(
            bound_root,
            dest,
            tag,
            &mut no_validation_hook,
            &mut no_hook,
        )
    }

    fn discard_backup_prevalidated_with_hook(
        &self,
        bound_root: &BoundRoot,
        dest: &VPath,
        tag: &UndoBackupTag,
        validation_hook: &mut (impl FnMut() + ?Sized),
        checkpoint_hook: &mut (impl FnMut(u8) -> Result<()> + ?Sized),
    ) -> Result<()> {
        let _guard = self.lock_mutations()?;
        bound_root.revalidate()?;
        validation_hook();
        bound_root.require_strong_path(dest, "discard_undo_backup", true)?;
        let Some(located) = self.locate_backup_locked(bound_root, dest, tag)? else {
            return Ok(());
        };
        checkpoint_hook(DISCARD_BEFORE_QUARANTINE)?;
        let mut cleanup = match located.position {
            DiscardPosition::Original(marker) => {
                if fs::symlink_metadata(&located.quarantine.backup).is_ok()
                    || fs::symlink_metadata(&located.quarantine.marker).is_ok()
                {
                    return Err(VfsError::AlreadyExists {
                        path: dest.display(),
                    });
                }
                quickthorn_platform::rename_no_replace(
                    &located.original.backup,
                    &located.quarantine.backup,
                )
                .map_err(|err| map_io_error(&err, dest))?;
                checkpoint_hook(DISCARD_AFTER_BACKUP_QUARANTINE)?;
                quickthorn_platform::rename_no_replace(
                    &located.original.marker,
                    &located.quarantine.marker,
                )
                .map_err(|err| map_io_error(&err, dest))?;
                checkpoint_hook(DISCARD_AFTER_PAIR_QUARANTINE)?;
                publish_cleanup_marker(
                    &backup_paths(&bound_root.resolve(dest)?, dest, tag)?,
                    &located.quarantine.backup,
                    &located.quarantine.marker,
                    dest,
                    &marker,
                )?
            }
            DiscardPosition::BackupQuarantined(marker) => {
                quickthorn_platform::rename_no_replace(
                    &located.original.marker,
                    &located.quarantine.marker,
                )
                .map_err(|err| map_io_error(&err, dest))?;
                checkpoint_hook(DISCARD_AFTER_PAIR_QUARANTINE)?;
                publish_cleanup_marker(
                    &backup_paths(&bound_root.resolve(dest)?, dest, tag)?,
                    &located.quarantine.backup,
                    &located.quarantine.marker,
                    dest,
                    &marker,
                )?
            }
            DiscardPosition::Quarantined(marker) => publish_cleanup_marker(
                &backup_paths(&bound_root.resolve(dest)?, dest, tag)?,
                &located.quarantine.backup,
                &located.quarantine.marker,
                dest,
                &marker,
            )?,
            DiscardPosition::Cleanup(cleanup) => cleanup,
        };
        checkpoint_hook(DISCARD_AFTER_CLEANUP_STATE)?;
        if cleanup.backup_present {
            remove_validated_cleanup(
                &located.quarantine.backup,
                &located.quarantine.marker,
                dest,
                &mut cleanup,
                &mut || checkpoint_hook(DISCARD_AFTER_DESCENDANT_REMOVAL),
            )?;
        }
        checkpoint_hook(DISCARD_AFTER_BACKUP_REMOVAL)?;
        remove_marker_if_unchanged(&located.quarantine.marker, dest, &cleanup.content)?;
        if fs::symlink_metadata(&located.quarantine.backup).is_ok()
            || fs::symlink_metadata(&located.quarantine.marker).is_ok()
        {
            return Err(VfsError::InvalidInput {
                message: format!("undo cleanup residue remains for {}", dest.display()),
            });
        }
        Ok(())
    }

    /// The guarded relocation in one step: Windows can rename the very entry
    /// whose identity was checked, whatever happens to its name meanwhile, so
    /// nothing has to be set aside first.
    ///
    /// `None` leaves the entry alone and the answer to
    /// [`Self::relocate_if_identity_matches_impl`].
    #[cfg(windows)]
    fn relocate_open_if_identity_matches(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
    ) -> Option<()> {
        if from.segments().is_empty() || to.segments().is_empty() || is_descendant(from, to) {
            return None;
        }
        let bound_root = self.bind_root().ok().filter(|root| root.ntfs)?;
        let (real_from, real_to) = (bound_root.resolve(from).ok()?, bound_root.resolve(to).ok()?);
        let (entry, _, current) =
            quickthorn_platform::fs_no_follow::open_for_rename(&real_from).ok()?;
        let current = current.filter(|id| id[0] == bound_root.accepted_directory.device)?;
        if !same_relocated_entry(&windows_relocation_token(current), identity) {
            return None;
        }
        let _folders = RenamingFolders::wait_for(real_from.parent()?, real_to.parent()?);
        // Shared, like a group of renames: the open entry is the checked one, and
        // it takes a free name only.
        let _guard = self.lock_mutations_shared().ok()?;
        bound_root.revalidate().ok()?;
        // Not before the waits: another job can put a link in the way meanwhile.
        if !quickthorn_platform::fs_no_follow::opened_in_place(&entry, &real_from)
            || !bound_root.strong_path_supported(to)
        {
            return None;
        }
        quickthorn_platform::rename_open_handle_no_replace(&entry, &real_to).ok()
    }

    /// Undo a plain small move while the checked source cannot be written,
    /// replaced or renamed. Once the copy is complete there is no fallback:
    /// a failed removal must report an error and leave both files intact.
    #[cfg(windows)]
    pub(crate) fn return_locked_file(
        &self,
        from: &VPath,
        dest: &Self,
        to: &VPath,
        proof: &MutationProof,
        folders: &quickthorn_platform::file_batch::FolderBatch,
    ) -> Option<Result<GuardedRelocationOutcome>> {
        use quickthorn_platform::locked_file;
        use std::io::{Read as _, Write as _};

        let source_root = self.bind_root().ok().filter(|root| root.ntfs)?;
        let target_root = dest.bind_root().ok().filter(|root| root.ntfs)?;
        let source = source_root.resolve(from).ok()?;
        let target = target_root.resolve(to).ok()?;
        if from.segments().is_empty()
            || to.segments().is_empty()
            || is_owned_internal_path(&source)
            || is_owned_internal_path(&target)
        {
            return None;
        }
        if !windows_plain_directory(source_root.accepted_directory.mode)
            || !windows_plain_directory(target_root.accepted_directory.mode)
        {
            return None;
        }
        // NTFS is faster opening existing files by their full name.
        // Confirm that name on the locked handle before reading.
        let mut file = locked_file::open_for_delete(&source).ok()?;
        if !quickthorn_platform::fs_no_follow::opened_in_place(&file, &source) {
            return None;
        }
        let meta = locked_file::Source::of(&file).ok()?;
        if meta.is_dir || !meta.is_plain || meta.len > 256 * 1024 {
            return None;
        }
        let mut read_proof = crate::local_undo::ReadProof::start(&file)?;
        if !read_proof.can_restore(source_root.accepted_directory.device, meta.len) {
            return None;
        }
        let mut bytes = vec![0; meta.len as usize];
        file.read_exact(&mut bytes).ok()?;
        read_proof.update(&bytes);
        if !read_proof.matches(&file, meta.len, proof) {
            return Some(Ok(GuardedRelocationOutcome::Stale));
        }
        // The Windows namespace lock covers both roots.
        let _guard = self.lock_mutations_shared().ok()?;
        source_root.revalidate().ok()?;
        target_root.revalidate().ok()?;
        // A path that the quick parent check cannot prove takes normal
        // validation, including alternate spellings and long paths.
        let mut copy =
            folders.create_unfinished(&target, target_root.accepted_directory.device, meta.len)?;
        copy.write_all(&bytes).ok()?;
        locked_file::finish(&copy, meta.facts).ok()?;
        Some(
            locked_file::delete_open(file)
                .map(|()| GuardedRelocationOutcome::Relocated)
                .map_err(|error| map_io_error(&error, from)),
        )
    }

    /// The guarded delete in one step. Windows can keep everyone else from
    /// changing or replacing an entry while its proof is checked, and then
    /// delete that very entry, so nothing has to be set aside first.
    ///
    /// `None` leaves the entry alone and the answer to
    /// [`Self::delete_if_proof_matches_prevalidated`]: the proof does not match,
    /// another program has the entry open, it is read-only, a link or behind
    /// one, or a folder with something in it.
    #[cfg(windows)]
    fn delete_locked_if_proof_matches(
        &self,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
    ) -> Option<()> {
        if mode == DeleteMode::Recursive {
            return None;
        }
        let (bound_root, _, entry) = self.lock_if_proof_matches(path, mode, proof)?;
        let _guard = self.lock_mutations_shared().ok()?;
        bound_root.revalidate().ok()?;
        quickthorn_platform::locked_file::delete_open(entry).ok()
    }

    /// Put a replaced file back in one step: check the new file while nobody
    /// else can touch it, find the old one, delete exactly the checked file and
    /// rename the old one. A crash in between leaves the name free and the old
    /// file in its backup, which a resumed undo puts back.
    ///
    /// `None` left both alone, for the ordinary way to handle or to explain.
    #[cfg(windows)]
    fn restore_locked_if_proof_matches(
        &self,
        dest: &VPath,
        backup: &UndoBackupTag,
        proof: &MutationProof,
    ) -> Option<Result<()>> {
        let (bound_root, real, entry) =
            self.lock_if_proof_matches(dest, DeleteMode::Single, proof)?;
        let _folder = RenamingFolders::wait_for(real.parent()?, real.parent()?);
        let _guard = self.lock_mutations_shared().ok()?;
        bound_root.revalidate().ok()?;
        let stashed = crate::local_undo::StashedFile::find(&real, dest, backup)?;
        quickthorn_platform::locked_file::delete_open(entry).ok()?;
        Some(
            stashed
                .put_back()
                .map_err(|error| map_io_error(&error, dest)),
        )
    }

    /// Open the backup of a plain file that lies where it was put, on this very
    /// drive and with no link on the way. `None` leaves the answer to
    /// [`Self::locate_backup_locked`].
    #[cfg(windows)]
    fn backup_in_place(
        &self,
        dest: &VPath,
        tag: &UndoBackupTag,
    ) -> Option<(BoundRoot, crate::local_undo::StashedFile)> {
        let bound_root = self.bind_root().ok().filter(|root| root.ntfs)?;
        let real = bound_root.resolve(dest).ok()?;
        let stashed = crate::local_undo::StashedFile::find(&real, dest, tag)
            .filter(|stashed| stashed.opened_here(&bound_root))?;
        Some((bound_root, stashed))
    }

    /// Open the entry at `path` so that nobody else can change, rename or
    /// delete it, if it still matches `proof`.
    #[cfg(windows)]
    fn lock_if_proof_matches(
        &self,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
    ) -> Option<(BoundRoot, PathBuf, fs::File)> {
        let bound_root = self.bind_root().ok().filter(|root| root.ntfs)?;
        if path.segments().is_empty() {
            return None;
        }
        let real = bound_root.resolve(path).ok()?;
        let entry = quickthorn_platform::locked_file::open_for_delete(&real).ok()?;
        // The proof already reads the volume and kind from this locked
        // handle. Check its volume-relative name too, to reject junctions.
        if !windows_plain_directory(bound_root.accepted_directory.mode)
            || crate::local_undo::locked_entry_proof(
                &entry,
                &real,
                path,
                bound_root.accepted_directory.device,
                mode == DeleteMode::EmptyDirectory,
                proof,
            )? != *proof
            || !quickthorn_platform::fs_no_follow::opened_in_place(&entry, &real)
        {
            return None;
        }
        Some((bound_root, real, entry))
    }

    fn delete_if_proof_matches_prevalidated(
        &self,
        bound_root: &BoundRoot,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
        tag: &UndoBackupTag,
        hook: &mut (impl FnMut() + ?Sized),
    ) -> Result<GuardedDeleteOutcome> {
        let real = bound_root.resolve(path)?;
        let mut no_hook = || {};
        let before = capture_entry_state_like(proof, &real, path, &mut no_hook)?;
        if mode == DeleteMode::EmptyDirectory {
            match before.directory_empty {
                Some(true) => {}
                Some(false) => {
                    return Err(VfsError::DirectoryNotEmpty {
                        path: path.display(),
                    })
                }
                None => {
                    return Err(VfsError::NotADirectory {
                        path: path.display(),
                    })
                }
            }
        }
        if before.proof() != *proof {
            return Ok(GuardedDeleteOutcome::Stale);
        }
        let prepared = self.prepare_stash(&real, path, tag)?;
        let (paths, marker) = {
            let _guard = self.lock_mutations()?;
            bound_root.revalidate()?;
            let current_real = bound_root.resolve(path)?;
            let marker = self
                .commit_prepared_stash_locked(&current_real, path, &prepared)?
                .ok_or_else(|| VfsError::InvalidInput {
                    message: format!(
                        "{} already had an undo backup before guarded delete",
                        path.display()
                    ),
                })?;
            let paths = backup_paths(&current_real, path, tag)?;
            (paths, marker)
        };
        let after = capture_entry_state_like(proof, &paths.backup, path, hook)?;
        if after.fingerprint != before.fingerprint {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "{} changed while guarded delete validated its quarantined entry",
                    path.display()
                ),
            });
        }
        let Some(validated) = valid_marker_content(&paths, path) else {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "{} changed after guarded delete validated it",
                    path.display()
                ),
            });
        };
        if validated.content != marker.content {
            return Err(VfsError::InvalidInput {
                message: format!("{} ownership changed during guarded delete", path.display()),
            });
        }
        self.discard_backup_prevalidated(bound_root, path, tag)?;
        Ok(GuardedDeleteOutcome::Deleted)
    }

    /// [`VfsProvider::list`] with an explicit liveness token threaded into
    /// the `stat` pool.
    ///
    /// `liveness` is held by whatever is alive on the producing side (the
    /// un-started stream, then the pool's producer and worker threads), so
    /// a test that keeps a clone can assert on [`Arc::strong_count`] and
    /// prove — portably, without `/proc` or platform thread APIs — that
    /// cancelling a listing left nothing running. Production goes through
    /// [`VfsProvider::list`], which passes a fresh token nobody observes.
    pub(crate) fn list_with_liveness(
        &self,
        path: &VPath,
        opts: &ListOptions,
        liveness: Arc<()>,
    ) -> Result<ListingStream> {
        let dir = self.resolve(path)?;
        // Eager, so a bad path (`NotFound`, permission denied on the
        // directory itself) is still reported synchronously from `list`
        // rather than surfacing as an empty stream later. Opening the
        // directory reads none of its entries.
        #[cfg(not(windows))]
        {
            let dirs_only = opts.dirs_only;
            let read_dir = fs::read_dir(&dir).map_err(|err| map_io_error(&err, path))?;
            let map = entry_result_from_fs;
            let ownership_dir = dir;
            let listed = move |item: &Result<DirEntry>| {
                // Deleted after its name was read, so it is not in the folder.
                if matches!(item, Err(VfsError::NotFound { .. })) {
                    return false;
                }
                item.as_ref().map_or(true, |entry| {
                    if dirs_only
                        && !matches!(
                            entry.metadata.file_type,
                            FileType::Dir | FileType::Symlink { .. }
                        )
                    {
                        return false;
                    }
                    let name = entry.name.as_os_str();
                    !is_staging_name(name)
                        && (!is_internal_name(name)
                            || !is_owned_internal_path(&ownership_dir.join(name)))
                })
            };
            // No helper threads left: the caller is already one of several
            // listing side by side, so the entries are mapped as it pulls them.
            if opts.max_workers == Some(0) {
                let entries = read_dir.map(map).filter(listed);
                return Ok(ListingStream::from_iter(entries));
            }
            let pool = opts
                .max_workers
                .map_or(self.stat_pool, |max| self.stat_pool.capped(max));
            let entries = parallel_map(read_dir, map, pool, liveness).filter(listed);
            Ok(ListingStream::from_iter(entries))
        }
        #[cfg(windows)]
        {
            let dirs_only = opts.dirs_only;
            let reader = open_bulk_reader(&dir).map_err(|err| map_io_error(&err, path))?;
            Ok(ListingStream::from_chunk_filler(
                windows_listing_chunk_filler(dir, reader, liveness, dirs_only),
            ))
        }
    }

    /// Resolve a [`VPath`] to a real filesystem path under `root`, in a form
    /// safe to pass directly to `std::fs` / platform trash calls regardless of
    /// path length.
    fn resolve(&self, path: &VPath) -> Result<PathBuf> {
        resolve_from_root(
            &self.root,
            sync_relative(self.sync_prefix.as_ref(), path)?.as_ref(),
        )
    }
}

/// A Mac disk is formatted to tell `Name` from `name` or not, so ask it. A path
/// that is not there yet gets the answer of the nearest folder that is.
#[cfg(target_os = "macos")]
fn disk_ignores_letter_case(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;

    path.ancestors()
        .find_map(|path| {
            let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
            // SAFETY: the path is NUL-terminated and stays alive for the call.
            match unsafe { libc::pathconf(path.as_ptr(), libc::_PC_CASE_SENSITIVE) } {
                0 => Some(true),
                1 => Some(false),
                _ => None,
            }
        })
        .unwrap_or(false)
}

fn sync_relative<'a>(
    prefix: Option<&VPath>,
    path: &'a VPath,
) -> Result<std::borrow::Cow<'a, VPath>> {
    match prefix {
        None => Ok(std::borrow::Cow::Borrowed(path)),
        Some(prefix) => {
            let Some(relative) = path.segments().strip_prefix(prefix.segments()) else {
                return Err(VfsError::InvalidInput {
                    message: format!("{} escaped its bound directory", path.display()),
                });
            };
            Ok(std::borrow::Cow::Owned(VPath::from_segments(
                relative.to_vec(),
            )))
        }
    }
}

/// True when `segment` is exactly one path component on this OS, so joining
/// it to a directory names an entry of that directory. A separator, a drive
/// prefix or a root would instead walk elsewhere or replace the base path
/// (F55). `.` stays allowed: it goes nowhere, and typed paths contain it.
fn is_one_component(segment: &OsStr) -> bool {
    use std::path::Component;
    let mut components = Path::new(segment).components();
    matches!(
        components.next(),
        Some(first @ (Component::Normal(_) | Component::CurDir)) if first.as_os_str() == segment
    ) && components.next().is_none()
}

/// Refuse a segment that would not name an entry of the directory it is
/// joined to. `path` is the whole path, for the message.
fn check_segment(segment: &OsStr, path: &VPath) -> Result<()> {
    if segment == OsStr::new("..") {
        return Err(VfsError::Other {
            message: format!("path traversal segment '..' rejected in {}", path.display()),
        });
    }
    if !is_one_component(segment) {
        return Err(VfsError::InvalidInput {
            message: format!(
                "{:?} is not a usable file name here, so {} was refused",
                segment.to_string_lossy(),
                path.display()
            ),
        });
    }
    Ok(())
}

fn resolve_from_root(root: &Path, path: &VPath) -> Result<PathBuf> {
    let mut real = root.to_path_buf();
    for segment in path.segments() {
        check_segment(segment.as_os_str(), path)?;
        if is_staging_name(segment.as_os_str()) {
            return Err(VfsError::NotFound {
                path: path.display(),
            });
        }
        real.push(segment.as_os_str());
        if is_owned_internal_path(&real) {
            return Err(VfsError::NotFound {
                path: path.display(),
            });
        }
    }
    resolve_fs_path(real).map_err(|err| VfsError::Io {
        message: format!(
            "failed to resolve filesystem path for {}: {err}",
            path.display()
        ),
    })
}

/// Finish resolving a joined root+segments path into the exact form handed
/// to `std::fs`.
///
/// On Windows, `std::fs` calls are subject to the legacy `MAX_PATH` (260
/// char) limit unless the path uses extended-length (`\\?\`-prefixed)
/// syntax, which in turn requires an absolute path. Rather than branch on
/// measured length (more branches, and a path that's short today can grow
/// past 260 tomorrow as segments are pushed), this unconditionally makes the
/// path absolute (`std::path::absolute`, stable since 1.79; a lexical
/// operation — it does not touch the filesystem or resolve symlinks) and
/// prepends the verbatim prefix, unless it's already there. That keeps
/// `list`/`metadata` working uniformly whether the resolved path is 20 chars
/// or 2000. Unix has no such limit (`PATH_MAX` is a per-syscall convention,
/// not enforced the way Win32 enforces `MAX_PATH`) and is left untouched.
#[cfg(windows)]
fn resolve_fs_path(real: PathBuf) -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;

    const VERBATIM_PREFIX: &str = r"\\?\";
    const VERBATIM_UNC_PREFIX: &str = r"\\?\UNC\";

    let absolute = if real.is_absolute() {
        real
    } else {
        std::path::absolute(&real)?
    };

    let wide: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    let prefix_wide: Vec<u16> = VERBATIM_PREFIX.encode_utf16().collect();
    if wide.starts_with(&prefix_wide) {
        return Ok(absolute);
    }

    // Windows UNC paths (`\\server\share\...`) must use `\\?\UNC\server\share\...`
    // rather than `\\?\\\server\share\...` (which Win32 rejects as invalid).
    if wide.len() >= 2 && wide[0] == u16::from(b'\\') && wide[1] == u16::from(b'\\') {
        use std::os::windows::ffi::OsStringExt;
        let mut prefixed = OsString::from(VERBATIM_UNC_PREFIX);
        prefixed.push(OsString::from_wide(&wide[2..]));
        return Ok(PathBuf::from(prefixed));
    }

    let mut prefixed = OsString::from(VERBATIM_PREFIX);
    prefixed.push(absolute.as_os_str());
    Ok(PathBuf::from(prefixed))
}

#[cfg(not(windows))]
fn resolve_fs_path(real: PathBuf) -> io::Result<PathBuf> {
    Ok(real)
}

mod links;
impl VfsProvider for LocalProvider {
    fn create_link(
        &self,
        link: &VPath,
        kind: crate::LinkKind,
        target: &crate::LinkTarget,
    ) -> Result<crate::LinkCreated> {
        self.create_local_link(link, kind, target)
    }
    fn remove_link_guarded(&self, link: &VPath, guard: &crate::LinkGuard) -> Result<()> {
        self.remove_local_link(link, guard)
    }

    fn check_sync_boundary(&self, root: &VPath, path: &VPath) -> Result<()> {
        #[cfg(any(target_os = "linux", windows))]
        return sync::check_boundary(self, root, path);
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (root, path);
            crate::unsupported("check_sync_boundary")
        }
    }

    fn bind_sync_directory(
        &self,
        root: &VPath,
        directory: &VPath,
    ) -> Result<Box<dyn crate::SyncDirectory + '_>> {
        #[cfg(any(target_os = "linux", windows))]
        return Ok(Box::new(sync::Directory::open(self, root, directory)?));
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (root, directory);
            crate::unsupported("bind_sync_directory")
        }
    }

    fn stable_undo_identity(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let bound = BoundRoot::open(&self.root).ok()?;
            let identity = bound.accepted_directory;
            Some(format!(
                "local-linux-v1:{:016x}:{:016x}:{:08x}",
                identity.device, identity.inode, identity.mode
            ))
        }
        #[cfg(windows)]
        {
            let bound = BoundRoot::open(&self.root).ok()?;
            if !bound.ntfs {
                return None;
            }
            let identity = bound.accepted_directory;
            Some(format!(
                "local-windows-v1:{:016x}:{:016x}:{:08x}",
                identity.device, identity.inode, identity.mode
            ))
        }
        #[cfg(target_os = "macos")]
        {
            unix_folder_relocation::identity(&self.root).ok()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            None
        }
    }

    fn kind(&self) -> crate::ProviderKind {
        crate::ProviderKind::Local
    }

    /// Staging names are unique per write and publication is a per-file
    /// rename, so concurrent writes into one directory keep every publish
    /// obligation (`local-provider` spec, "Local provider runs independent
    /// items in parallel").
    fn parallel_items(&self) -> usize {
        parallel_items_for_storage_tier(self.storage_tier())
    }

    fn parallel_reader(&self) -> Option<&(dyn VfsProvider + Sync)> {
        Some(self)
    }

    fn local_provider_ref(&self) -> Option<&crate::LocalProvider> {
        Some(self)
    }

    /// Windows file systems resolve names case-insensitively by default;
    /// elsewhere the local provider compares names exactly (a
    /// case-insensitive macOS volume is treated as exact — the conservative
    /// side: two spellings are then searched as two roots).
    fn case_insensitive_names(&self, path: &VPath) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.resolve(path)
                .is_ok_and(|path| disk_ignores_letter_case(&path))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = path;
            cfg!(windows)
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            metadata_no_follow: cfg!(any(unix, windows)),
            read: true,
            read_bounded_no_follow: cfg!(any(unix, windows)),
            write: true,
            mkdir: true,
            delete: true,
            rename: true,
            watch: true,
            // Earned by staging beside the destination and renaming into
            // place, and held to it by the conformance suite rather than
            // asserted here — see `local_write`.
            atomic_publish: true,
            staged_readback: true,
            // Platform fast-copy into the same staged artefact; see
            // `local_fast_copy`. Advertised only where the OS path is
            // implemented (linux/macos/windows).
            fast_copy: cfg!(any(target_os = "linux", target_os = "macos", windows)),
            // Linux strong paths stay bound to an accepted root descriptor
            // through `/proc/self/fd`; Windows holds the root open without
            // delete sharing and proves identity by volume serial + file ID
            // (ADR-0150). macOS does not claim undo safety without a binding.
            strong_mutation_proof: crate::local_undo::stable_identity_supported(),
            undo_backup: crate::local_undo::stable_identity_supported()
                && quickthorn_platform::rename_no_replace_supported(),
            set_mtime: quickthorn_platform::file_attrs::supports_timestamps(),
            set_windows_attrs: quickthorn_platform::file_attrs::supports_windows_attrs(),
            create_symlink: true,
            create_hardlink: true,
            create_junction: cfg!(windows),
            set_posix_mode: quickthorn_platform::file_attrs::supports_posix_mode(),
        }
    }

    fn capabilities_at(&self, path: &VPath) -> Result<Capabilities> {
        let mut capabilities = self.capabilities();
        if capabilities.strong_mutation_proof {
            let stable = self
                .bind_root()
                .is_ok_and(|root| root.strong_path_supported(path));
            capabilities.strong_mutation_proof &= stable;
            capabilities.undo_backup &= stable;
        }
        Ok(capabilities)
    }

    /// List `path`, resolving each entry's metadata across a small worker
    /// pool (Task 7.3).
    ///
    /// `read_dir` itself stays serial — it is one `getdents`-style stream
    /// and cannot be split — but the per-entry `stat` that turns a name
    /// into a [`DirEntry`] (~80% of a large listing's cost) is fanned out
    /// by `parallel_map`. That is purely a wall-clock change: the stream
    /// still yields entries in `read_dir` order, still yields a per-entry
    /// failure as an `Err` item in place rather than aborting (an entry
    /// deleted before its `stat` is left out instead), and is still
    /// lazy — no thread is spawned, and no directory entry is read, until
    /// the caller pulls the first item. A directory smaller than one pool
    /// chunk spawns no thread at all, and [`ListOptions::max_workers`] caps
    /// the pool (`Some(0)`: none). Dropping the stream tears the pool
    /// down; see the `list_pool` module docs for the full protocol.
    fn list(&self, path: &VPath, opts: ListOptions) -> Result<ListingStream> {
        self.list_with_liveness(path, &opts, Arc::new(()))
    }

    fn is_online_only(&self, path: &VPath) -> bool {
        self.resolve(path)
            .is_ok_and(|real| quickthorn_platform::online_only::is_online_only(&real))
    }

    fn metadata(&self, path: &VPath) -> Result<Metadata> {
        let real = self.resolve(path)?;
        // `symlink_metadata`: report the node itself, not its target.
        let meta = fs::symlink_metadata(&real).map_err(|err| map_io_error(&err, path))?;
        let file_type = classify_file_type(|| real.clone(), &meta);
        // The root path (no segments) has no name of its own and is never
        // hidden; an empty `OsStr` naturally satisfies that on Unix (no
        // leading `.`) and is ignored by the Windows attribute check.
        let empty_name = OsStr::new("");
        let name = path
            .segments()
            .last()
            .map(|segment| segment.as_os_str())
            .unwrap_or(empty_name);
        Ok(Metadata {
            attributes: local_entry_attributes(&meta),
            object_identity: local_object_identity(&meta),
            file_type,
            is_hidden: is_hidden(name, &meta),
            size: meta.len(),
            mtime: mtime_secs(&meta),
            extras: None,
        })
    }

    fn observe_identity(&self, path: &VPath) -> Result<Option<crate::ObjectIdentity>> {
        #[cfg(windows)]
        {
            quickthorn_platform::fs_no_follow::entry_identity(&self.resolve(path)?)
                .map(|identity| Some(crate::ObjectIdentity(identity)))
                .map_err(|error| map_io_error(&error, path))
        }
        #[cfg(not(windows))]
        {
            self.metadata(path).map(|metadata| metadata.object_identity)
        }
    }

    fn metadata_no_follow(&self, path: &VPath) -> Result<Metadata> {
        let real = self.resolve(path)?;
        let (meta, link) = quickthorn_platform::fs_no_follow::metadata(&real)
            .map_err(|error| map_io_error(&error, path))?;
        let file_type = if link {
            FileType::Symlink { target: None }
        } else if meta.is_dir() {
            FileType::Dir
        } else {
            FileType::File
        };
        let name = path
            .segments()
            .last()
            .map_or(OsStr::new(""), |name| name.as_os_str());
        Ok(Metadata {
            attributes: local_entry_attributes(&meta),
            object_identity: local_object_identity(&meta),
            file_type,
            is_hidden: is_hidden(name, &meta),
            size: meta.len(),
            mtime: mtime_secs(&meta),
            extras: None,
        })
    }

    fn read_bounded_no_follow(&self, path: &VPath, limit: usize) -> Result<Vec<u8>> {
        use quickthorn_platform::fs_no_follow::OpenError;
        use std::io::Read;

        let maximum = limit
            .checked_add(1)
            .and_then(|value| u64::try_from(value).ok())
            .ok_or_else(|| VfsError::InvalidInput {
                message: "bounded read limit must leave room for one extra byte".into(),
            })?;
        let real = self.resolve(path)?;
        let file = quickthorn_platform::fs_no_follow::open_regular_file(&real).map_err(
            |error| match error {
                OpenError::Link => VfsError::LinkRefused {
                    path: path.display(),
                },
                OpenError::Directory => VfsError::IsADirectory {
                    path: path.display(),
                },
                OpenError::SpecialFile => VfsError::NotRegularFile {
                    path: path.display(),
                },
                OpenError::Io(error) => map_io_error(&error, path),
            },
        )?;
        let mut bytes = Vec::new();
        std::io::Read::take(file, maximum)
            .read_to_end(&mut bytes)
            .map_err(|error| map_io_error(&error, path))?;
        Ok(bytes)
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        let real = self.resolve(path)?;
        // Open first, then ask the handle: a stat before the open is a
        // second open/close on Windows, nearly doubling the per-file cost of
        // a content search. On Unix `File::open` on a directory succeeds and
        // only the first `read` fails, so the handle's own metadata names
        // it here instead of at an arbitrary later point.
        //
        // `O_NONBLOCK` because a FIFO with no writer blocks a plain open
        // until one appears, beyond any caller's cancel. It has no effect on
        // regular files, the only kind this hands on.
        #[cfg(unix)]
        let opened = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&real)
        };
        #[cfg(not(unix))]
        let opened = fs::File::open(&real);
        let file = match opened {
            Ok(file) => file,
            Err(err) => {
                // Windows refuses to open a directory at all; only on that
                // failure path is a stat worth its cost.
                if fs::metadata(&real).is_ok_and(|meta| meta.is_dir()) {
                    return Err(VfsError::IsADirectory {
                        path: path.display(),
                    });
                }
                return Err(map_io_error(&err, path));
            }
        };
        let meta = file.metadata().map_err(|err| map_io_error(&err, path))?;
        if meta.is_dir() {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        // FIFOs, sockets and devices list as `FileType::File`, but their
        // content may never start or never end.
        if !meta.is_file() {
            return Err(VfsError::InvalidInput {
                message: format!("not a regular file: {}", path.display()),
            });
        }
        Ok(ReadHandle::new(Box::new(LocalReadSource::new(
            file,
            path.clone(),
            (meta.len() > 0).then_some(meta.len()),
        ))))
    }

    fn write(&self, path: &VPath, opts: WriteOptions) -> Result<WriteHandle> {
        let bound_root = self.bind_root()?;
        let real = bound_root.resolve(path)?;
        if path.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot write over the provider root".to_owned(),
            });
        }
        // The parent is validated up front so "there is no such directory"
        // and "that is a file, not a directory" are answered by `write`
        // rather than by whichever chunk happens to hit the disk first.
        let parent = real.parent().ok_or_else(|| VfsError::InvalidInput {
            message: format!("{} has no parent directory", path.display()),
        })?;
        let prechecks = crate::local_write::prechecks_before_acting(opts.no_replace);
        // Without pre-checks the staging open below answers the same
        // question — it fails on a missing or non-directory parent — and a
        // stat after that failure names it; this is the parent it looks at.
        let unchecked_parent = (!prechecks).then(|| parent.to_path_buf());
        if prechecks {
            #[cfg(test)]
            crate::local_write::record_precheck(crate::local_write::PrecheckTestEvent::Parent);
            match fs::metadata(parent) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => {
                    return Err(VfsError::NotADirectory {
                        path: parent_display(path),
                    })
                }
                Err(err) => {
                    return Err(match err.kind() {
                        io::ErrorKind::NotFound => VfsError::NotFound {
                            path: parent_display(path),
                        },
                        _ => map_io_error(&err, path),
                    })
                }
            }
            // Refused here as well as in `finish`: a caller that streams a
            // gigabyte before being told the destination was a directory all
            // along has been let down. Unchecked (Windows no-replace), the
            // publishing rename refuses it instead — see
            // `prechecks_before_acting` for why that trade is made.
            #[cfg(test)]
            crate::local_write::record_precheck(crate::local_write::PrecheckTestEvent::Destination);
            if fs::symlink_metadata(&real).is_ok_and(|meta| meta.is_dir()) {
                return Err(VfsError::IsADirectory {
                    path: path.display(),
                });
            }
        }
        if opts.direct_new_file && opts.no_replace && !opts.require_proof {
            let direct = crate::local_write::DirectFile::create(
                real,
                path.clone(),
                Arc::clone(&self.mutation_lock),
                bound_root,
            )
            .map_err(|err| match unchecked_parent {
                Some(parent) => {
                    crate::local_write::parent_refusal(&parent, || parent_display(path))
                        .unwrap_or(err)
                }
                None => err,
            })?;
            return Ok(WriteHandle::new(Box::new(direct)));
        }
        let staged = StagedFile::create(
            real,
            path.clone(),
            opts.staging_tag.as_ref(),
            opts.require_proof,
            opts.no_replace,
            Arc::clone(&self.mutation_lock),
            bound_root,
        )
        .map_err(|err| match unchecked_parent {
            Some(parent) => {
                crate::local_write::parent_refusal(&parent, || parent_display(path)).unwrap_or(err)
            }
            None => err,
        })?;
        Ok(WriteHandle::new(Box::new(staged)))
    }

    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: crate::provider::FastCopyOptions,
        on_segment: &mut dyn FnMut(crate::provider::FastCopyProgress) -> bool,
    ) -> Result<crate::provider::FastCopyReport> {
        if !self.capabilities().fast_copy {
            return crate::provider::unsupported("fast_copy");
        }
        let bound_root = self.bind_root()?;
        let source_os = bound_root.resolve(source)?;
        let dest_os = bound_root.resolve(dest)?;
        self.fast_copy_resolved(
            &source_os,
            source,
            &dest_os,
            dest,
            &bound_root,
            opts,
            on_segment,
        )
    }

    fn copy_batch(
        &self,
        items: &[CopyBatchItem<'_>],
        opts: CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Option<Vec<Option<Result<FastCopyReport>>>> {
        self.copy_batch_from_local(self, items, opts, stop_on_error, interrupted)
    }

    fn copy_batch_verified(
        &self,
        items: &[CopyBatchItem<'_>],
        opts: CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
        digest_bytes: &dyn Fn(&[u8]) -> [u8; 32],
        before_publish: crate::provider::VerifiedCopyBeforePublish<'_>,
    ) -> Option<Vec<Option<Result<FastCopyReport>>>> {
        self.copy_batch_from_local_verified(
            self,
            items,
            opts,
            stop_on_error,
            interrupted,
            digest_bytes,
            before_publish,
        )
    }

    /// Removes any staging artefact left beside `dest` under `tag`.
    ///
    /// See [`VfsProvider::discard_incomplete`] for the obligations; the
    /// mechanism is in `local_write`, which owns the naming this has to match.
    ///
    /// `dest` is resolved the same way `write` resolves it — through
    /// [`Self::resolve`], which refuses staging names — so a caller cannot
    /// reach an artefact by naming one directly, only by naming the
    /// destination it belongs to.
    fn summarize_dir(
        &self,
        path: &VPath,
        check_volume: bool,
        root_dev: Option<u64>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Option<Result<crate::provider::DirSummary>> {
        #[cfg(windows)]
        {
            if check_volume && root_dev.is_some() {
                return None;
            }
            let dir = match self.resolve(path) {
                Ok(dir) => dir,
                Err(err) => return Some(Err(err)),
            };
            let mut reader = match open_bulk_reader(&dir) {
                Ok(reader) => reader,
                Err(err) => return Some(Err(map_io_error(&err, path))),
            };
            const NAME_SURROGATE: u32 = 0x2000_0000;
            let mut own_bytes = 0u64;
            let mut child_dirs = Vec::new();
            let mut excluded = Vec::new();
            let visit_res = reader.for_each_raw_cancellable(cancel, |view| {
                // Only dotfiles can match Quickthorn's `.quickthorn-staging.*` / `.quickthorn-undo-*`
                // internal prefixes; ordinary files skip filename allocation entirely.
                let is_dot = view.name_wide.first() == Some(&(b'.' as u16));
                let is_reparse_link = view.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    && view.reparse_tag & NAME_SURROGATE != 0;
                let is_dir = view.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;

                if !is_dot && !is_dir && !is_reparse_link {
                    own_bytes = own_bytes.saturating_add(view.size);
                    return;
                }
                let raw = view.to_raw_entry();
                let name_os = &*raw.name;
                if is_dot
                    && (is_staging_name(name_os)
                        || (is_internal_name(name_os)
                            && is_owned_internal_path(&dir.join(name_os))))
                {
                    return;
                }
                if is_reparse_link {
                    if matches!(
                        symlink_type(&dir.join(name_os)),
                        FileType::Symlink {
                            target: Some(TargetKind::Dir) | None
                        }
                    ) {
                        excluded.push(VfsName::from(raw.name));
                    }
                } else if is_dir {
                    child_dirs.push(VfsName::from(raw.name));
                } else {
                    own_bytes = own_bytes.saturating_add(raw.size);
                }
            });
            match visit_res {
                Ok(true) => Some(Ok(crate::provider::DirSummary {
                    own_bytes,
                    child_dirs,
                    excluded,
                    read_error: false,
                })),
                Ok(false) => Some(Err(VfsError::Other {
                    message: "directory summary cancelled".to_owned(),
                })),
                Err(err) if reader.queries() == 1 && is_bulk_query_unsupported(&err) => None,
                Err(_) => Some(Ok(crate::provider::DirSummary {
                    own_bytes,
                    child_dirs,
                    excluded,
                    read_error: true,
                })),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (path, check_volume, root_dev, cancel);
            None
        }
    }

    #[cfg(windows)]
    fn try_publish_member_in(
        &self,
        path: &VPath,
        bytes: &[u8],
        interrupted: &dyn Fn() -> bool,
        folders: &quickthorn_platform::file_batch::FolderBatch,
    ) -> Option<Result<crate::provider::WritePublication>> {
        use quickthorn_platform::locked_file;
        use std::io::Write as _;

        if bytes.len() > 256 * 1024 || path.segments().is_empty() {
            return None;
        }
        let root = self.bind_root().ok().filter(|root| root.ntfs)?;
        let dest = root.resolve(path).ok()?;
        let _guard = self.lock_mutations_shared().ok()?;
        root.revalidate().ok()?;
        if is_owned_internal_path(&dest) {
            return None;
        }
        // A failed exclusive create (including a late occupant) leaves
        // conflict handling and error typing to the ordinary write path.
        if !windows_plain_directory(root.accepted_directory.mode) {
            return None;
        }
        let mut file =
            folders.create_unfinished(&dest, root.accepted_directory.device, bytes.len() as u64)?;
        Some((|| {
            file.write_all(bytes)
                .map_err(|error| map_io_error(&error, path))?;
            let mut hasher = crate::local_undo::file_proof_hasher();
            hasher.update(bytes);
            if interrupted() {
                return Err(VfsError::Other {
                    message: String::new(),
                });
            }
            locked_file::finish_new(&file).map_err(|error| map_io_error(&error, path))?;
            #[cfg(test)]
            crate::local_write::record_publish_event(
                crate::local_write::PublishTestEvent::LockedComplete,
            );
            Ok(crate::provider::WritePublication {
                proof: crate::local_undo::open_file_proof(hasher, &file),
            })
        })())
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<()> {
        let _guard = self.lock_mutations_shared()?;
        let real = self.resolve(dest)?;
        crate::local_write::discard_staged(&real, dest, tag)
    }

    fn discard_incomplete_batch(&self, items: &[(&VPath, &StagingTag)]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let _guard = self.lock_mutations_shared()?;
        let mut by_parent: std::collections::HashMap<PathBuf, Vec<(&VPath, &StagingTag)>> =
            std::collections::HashMap::new();
        let mut first_err: Option<VfsError> = None;
        for &(dest, tag) in items {
            let real = match self.resolve(dest) {
                Ok(real) => real,
                Err(err) => {
                    first_err.get_or_insert(err);
                    continue;
                }
            };
            if let Err(err) = crate::local_write::discard_unfinished(&real, dest) {
                first_err.get_or_insert(err);
            }
            if let Some(parent) = real.parent() {
                by_parent
                    .entry(parent.to_path_buf())
                    .or_default()
                    .push((dest, tag));
            }
        }
        for (parent, group) in by_parent {
            if let Err(err) = crate::local_write::discard_staged_parent_batch(&parent, &group) {
                first_err.get_or_insert(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn capture_mutation_proof(&self, path: &VPath) -> Result<MutationProof> {
        let bound_root = self.bind_strong_path(path, "capture_mutation_proof", false, false)?;
        let real = bound_root.resolve(path)?;
        let proof = crate::local_undo::capture_mutation_proof(&real, path)?;
        bound_root.require_strong_path(path, "capture_mutation_proof", false)?;
        Ok(proof)
    }

    fn capture_identity_proof(&self, path: &VPath) -> Result<MutationProof> {
        let bound_root = self.bind_root()?;
        let real = bound_root.resolve(path)?;
        crate::local_undo::staged_identity(&real)
            .and_then(|file| file.published_proof(&real, path, &bound_root))
            .ok_or(VfsError::Unsupported {
                op: "capture_identity_proof",
            })
    }

    fn capture_relocation_identity(&self, path: &VPath) -> Result<String> {
        #[cfg(target_os = "linux")]
        {
            let bound_root =
                self.bind_strong_path(path, "capture_relocation_identity", false, false)?;
            let _guard = self.lock_mutations()?;
            bound_root.revalidate()?;
            let identity = relocation_identity_text(create_relocation_identity(
                &bound_root.resolve(path)?,
                path,
            )?);
            bound_root.require_strong_path(path, "capture_relocation_identity", false)?;
            Ok(identity)
        }
        #[cfg(windows)]
        {
            let bound_root = self.bind_root()?;
            if let Some(identity) =
                bound_root.relocation_identity_in_place(&bound_root.resolve(path)?)
            {
                return Ok(identity);
            }
            let bound_root =
                self.bind_strong_path(path, "capture_relocation_identity", false, false)?;
            let identity = current_relocation_identity(&bound_root.resolve(path)?, path)?.ok_or(
                VfsError::Unsupported {
                    op: "capture_relocation_identity",
                },
            )?;
            bound_root.require_strong_path(path, "capture_relocation_identity", false)?;
            Ok(identity)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = path;
            Err(VfsError::Unsupported {
                op: "capture_relocation_identity",
            })
        }
    }

    fn mutation_proof_matches(&self, path: &VPath, proof: &MutationProof) -> Result<bool> {
        #[cfg(windows)]
        if let Ok(root) = self.bind_root() {
            if root.ntfs
                && windows_plain_directory(root.accepted_directory.mode)
                && crate::local_undo::file_proof_matches_in_place(
                    &root.resolve(path)?,
                    proof,
                    root.accepted_directory.device,
                )
            {
                return Ok(true);
            }
        }
        let bound_root = self.bind_strong_path(path, "mutation_proof_matches", false, false)?;
        let real = bound_root.resolve(path)?;
        let matches = crate::local_undo::mutation_proof_matches(&real, path, proof)?;
        bound_root.require_strong_path(path, "mutation_proof_matches", false)?;
        Ok(matches)
    }

    fn inspect_relocation_identity(&self, path: &VPath, recorded: &str) -> Result<String> {
        #[cfg(windows)]
        let directory = recorded.starts_with(WINDOWS_DIRECTORY_RELOCATION);
        #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
        let directory = recorded.starts_with(unix_folder_relocation::NATIVE_DIRECTORY_PREFIX);
        #[cfg(not(any(
            windows,
            all(target_os = "linux", target_env = "gnu"),
            target_os = "macos"
        )))]
        let directory = false;
        let current = if directory {
            self.capture_directory_relocation_identity(path)?
        } else {
            self.capture_relocation_identity(path)?
        };
        Ok(if same_relocated_entry(&current, recorded) {
            recorded.to_owned()
        } else {
            current
        })
    }

    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
    fn capture_directory_relocation_identity(&self, path: &VPath) -> Result<String> {
        unix_folder_relocation::identity(&self.resolve(path)?)
    }

    #[cfg(windows)]
    fn capture_directory_relocation_identity(&self, path: &VPath) -> Result<String> {
        let bound_root =
            self.bind_strong_path(path, "capture_directory_relocation_identity", false, false)?;
        windows_directory_key(&bound_root.resolve(path)?, path).map(windows_directory_token)
    }

    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
    fn relocate_checked_directory(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        parent: &quickthorn_platform::folder_identity::FolderIdentity,
        guard_tag: &UndoBackupTag,
    ) -> Result<GuardedRelocationOutcome> {
        let _guard = self.lock_mutations()?;
        unix_folder_relocation::relocate(
            &self.resolve(from)?,
            &self.resolve(to)?,
            identity,
            guard_tag,
            Some(parent),
            &mut |_| Ok(()),
        )
    }

    fn delete_if_proof_matches(
        &self,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
        tag: &UndoBackupTag,
    ) -> Result<GuardedDeleteOutcome> {
        #[cfg(windows)]
        if self
            .delete_locked_if_proof_matches(path, mode, proof)
            .is_some()
        {
            return Ok(GuardedDeleteOutcome::Deleted);
        }
        let bound_root = self.bind_strong_path(path, "delete_if_proof_matches", false, false)?;
        if mode == DeleteMode::Recursive {
            return Err(VfsError::Unsupported {
                op: "delete_if_proof_matches_recursive",
            });
        }
        if path.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot delete the provider root".to_owned(),
            });
        }
        let mut no_hook = || {};
        self.delete_if_proof_matches_prevalidated(&bound_root, path, mode, proof, tag, &mut no_hook)
    }

    fn relocate_if_identity_matches(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        guard_tag: &UndoBackupTag,
    ) -> Result<GuardedRelocationOutcome> {
        #[cfg(windows)]
        if identity.starts_with(WINDOWS_DIRECTORY_RELOCATION) {
            let _guard = self.lock_mutations()?;
            let source = self.resolve(from)?;
            let destination = self.resolve(to)?;
            let current = windows_directory_key(&source, from)?;
            if !same_relocated_entry(&windows_directory_token(current), identity) {
                return Ok(GuardedRelocationOutcome::Stale);
            }
            let parent = destination.parent().ok_or(VfsError::Unsupported {
                op: "guarded directory relocation",
            })?;
            let parent = windows_directory_key(parent, to).and_then(windows_directory_identity)?;
            quickthorn_platform::rename_checked_directory(
                &source,
                &destination,
                &windows_directory_identity(current)?,
                &parent,
                current[3],
            )
            .map_err(|error| map_io_error(&error, to))?;
            return Ok(GuardedRelocationOutcome::Relocated);
        }
        #[cfg(windows)]
        if self
            .relocate_open_if_identity_matches(from, to, identity)
            .is_some()
        {
            return Ok(GuardedRelocationOutcome::Relocated);
        }
        #[cfg(any(target_os = "linux", windows))]
        {
            let mut no_hook = |_| Ok(());
            self.relocate_if_identity_matches_impl(from, to, identity, guard_tag, &mut no_hook)
        }
        #[cfg(target_os = "macos")]
        {
            let _guard = self.lock_mutations()?;
            unix_folder_relocation::relocate(
                &self.resolve(from)?,
                &self.resolve(to)?,
                identity,
                guard_tag,
                None,
                &mut |_| Ok(()),
            )
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (from, to, identity, guard_tag);
            Err(VfsError::Unsupported {
                op: "relocate_if_identity_matches",
            })
        }
    }

    #[cfg(unix)]
    fn may_move_by_name(&self, from: &VPath, to: &VPath) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let device = |path| Some(fs::metadata(self.resolve(path).ok()?).ok()?.dev());
        match (device(from), device(to)) {
            (Some(from), Some(to)) => from == to,
            _ => true,
        }
    }

    fn supports_guarded_relocation(&self, from: &VPath, to: &VPath) -> bool {
        #[cfg(target_os = "linux")]
        {
            let Ok(bound_root) = self.bind_root() else {
                return false;
            };
            let generic = quickthorn_platform::rename_no_replace_supported()
                && bound_root.strong_path_supported(from)
                && bound_root.strong_path_supported(to)
                && bound_root.resolve(from).is_ok_and(|path| {
                    read_relocation_identity(&path, from).is_ok_and(|identity| identity.is_some())
                });
            #[cfg(target_env = "gnu")]
            {
                generic
                    || self
                        .resolve(from)
                        .and_then(|from| self.resolve(to).map(|to| (from, to)))
                        .is_ok_and(|(from, to)| unix_folder_relocation::supported(&from, &to))
            }
            #[cfg(not(target_env = "gnu"))]
            generic
        }
        #[cfg(windows)]
        {
            let Ok(bound_root) = self.bind_root() else {
                return false;
            };
            let Ok(real) = bound_root.resolve(from) else {
                return false;
            };
            quickthorn_platform::rename_no_replace_supported()
                && bound_root.strong_path_supported(to)
                && (bound_root.relocation_identity_in_place(&real).is_some()
                    || bound_root.strong_path_supported(from)
                        && current_relocation_identity(&real, from).is_ok_and(|id| id.is_some()))
        }
        #[cfg(target_os = "macos")]
        {
            self.resolve(from)
                .and_then(|from| self.resolve(to).map(|to| (from, to)))
                .is_ok_and(|(from, to)| unix_folder_relocation::supported(&from, &to))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (from, to);
            false
        }
    }

    fn stash_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> Result<()> {
        let bound_root = self.bind_strong_path(dest, "stash_undo_backup", true, false)?;
        let mut no_lock_hook = || {};
        let mut no_post_move_hook = || {};
        self.stash_backup_prevalidated(
            &bound_root,
            dest,
            tag,
            &mut no_lock_hook,
            &mut no_post_move_hook,
        )
        .map(|_| ())
    }

    #[cfg(windows)]
    fn stash_undo_backups(&self, entries: &[(&VPath, &UndoBackupTag)]) -> Vec<Result<()>> {
        let done = if entries.len() > 1 {
            self.stash_files_together(entries)
        } else {
            None
        }
        .unwrap_or_default();
        entries
            .iter()
            .enumerate()
            .map(|(at, (dest, tag))| {
                if done.get(at) == Some(&true) {
                    Ok(())
                } else {
                    self.stash_undo_backup(dest, tag)
                }
            })
            .collect()
    }

    fn restore_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> Result<()> {
        #[cfg(windows)]
        if let Some((bound_root, stashed)) = self.backup_in_place(dest, tag) {
            let _folder = stashed.folder().map(|at| RenamingFolders::wait_for(at, at));
            let _guard = self.lock_mutations_shared()?;
            bound_root.revalidate()?;
            return stashed
                .put_back()
                .map_err(|error| map_io_error(&error, dest));
        }
        let bound_root = self.bind_strong_path(dest, "restore_undo_backup", true, true)?;
        self.restore_backup_prevalidated(&bound_root, dest, tag)
    }

    fn discard_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> Result<()> {
        #[cfg(windows)]
        if let Some((bound_root, stashed)) = self.backup_in_place(dest, tag) {
            let _folder = stashed.folder().map(|at| RenamingFolders::wait_for(at, at));
            let _guard = self.lock_mutations_shared()?;
            bound_root.revalidate()?;
            if stashed.discard() {
                return Ok(());
            }
        }
        let bound_root = self.bind_strong_path(dest, "discard_undo_backup", true, true)?;
        self.discard_backup_prevalidated(&bound_root, dest, tag)
    }

    fn undo_backup_exists(&self, dest: &VPath, tag: &UndoBackupTag) -> Result<bool> {
        #[cfg(windows)]
        if self.backup_in_place(dest, tag).is_some() {
            return Ok(true);
        }
        let bound_root = self.bind_strong_path(dest, "undo_backup_exists", true, true)?;
        let _guard = self.lock_mutations()?;
        bound_root.revalidate()?;
        bound_root.require_strong_path(dest, "undo_backup_exists", true)?;
        Ok(self
            .locate_backup_locked(&bound_root, dest, tag)?
            .is_some_and(|located| matches!(located.position, DiscardPosition::Original(_))))
    }

    fn restore_backup_if_proof_matches(
        &self,
        dest: &VPath,
        backup: &UndoBackupTag,
        proof: &MutationProof,
        rollback_tag: &UndoBackupTag,
    ) -> Result<GuardedBackupRestoreOutcome> {
        #[cfg(windows)]
        if let Some(done) = self.restore_locked_if_proof_matches(dest, backup, proof) {
            return done.map(|()| GuardedBackupRestoreOutcome::Restored);
        }
        let bound_root =
            self.bind_strong_path(dest, "restore_backup_if_proof_matches", true, true)?;
        let real = bound_root.resolve(dest)?;
        let mut no_hook = || {};
        let before = match capture_entry_state_like(proof, &real, dest, &mut no_hook) {
            Ok(state) if state.proof() == *proof => state,
            // Most likely this backup already took its place back. A look for
            // it all over the drive would not change the answer.
            Ok(_) if !path_exists(&backup_paths(&real, dest, backup)?.marker, dest)? => {
                return Ok(GuardedBackupRestoreOutcome::BackupMissing)
            }
            Ok(_) | Err(VfsError::NotFound { .. }) => {
                return Ok(GuardedBackupRestoreOutcome::Stale)
            }
            Err(error) => return Err(error),
        };
        if !self.undo_backup_exists(dest, backup)? {
            return Ok(GuardedBackupRestoreOutcome::BackupMissing);
        }
        let mut no_lock_hook = || {};
        let mut no_post_move_hook = || {};
        let rollback_paths = self.stash_backup_prevalidated(
            &bound_root,
            dest,
            rollback_tag,
            &mut no_lock_hook,
            &mut no_post_move_hook,
        )?;
        let after = capture_entry_state_like(proof, &rollback_paths.backup, dest, &mut no_hook);
        let unchanged = after.is_ok_and(|state| state.fingerprint == before.fingerprint);
        if !unchanged {
            self.restore_backup_prevalidated(&bound_root, dest, rollback_tag)?;
            return Ok(GuardedBackupRestoreOutcome::Stale);
        }
        match self.restore_backup_prevalidated(&bound_root, dest, backup) {
            Ok(()) => {
                self.discard_backup_prevalidated(&bound_root, dest, rollback_tag)?;
                Ok(GuardedBackupRestoreOutcome::Restored)
            }
            Err(VfsError::NotFound { .. }) => {
                self.restore_backup_prevalidated(&bound_root, dest, rollback_tag)?;
                Ok(GuardedBackupRestoreOutcome::BackupMissing)
            }
            Err(error) => {
                let rollback = self.restore_backup_prevalidated(&bound_root, dest, rollback_tag);
                match rollback {
                    Ok(()) => Err(error),
                    Err(rollback_error) => Err(VfsError::Other {
                        message: format!(
                            "replacement restore failed for {} ({error}); current result remains under exact rollback tag {} ({rollback_error})",
                            dest.display(),
                            rollback_tag
                        ),
                    }),
                }
            }
        }
    }

    #[cfg(unix)]
    fn folder_mode(&self, path: &VPath) -> Option<u32> {
        use std::os::unix::fs::PermissionsExt;

        let meta = fs::symlink_metadata(self.resolve(path).ok()?).ok()?;
        meta.is_dir().then(|| meta.permissions().mode() & 0o777)
    }

    fn mkdir(&self, path: &VPath) -> Result<()> {
        let _guard = self.lock_mutations_shared()?;
        let real = self.resolve(path)?;
        if path.segments().is_empty() {
            return Err(VfsError::AlreadyExists {
                path: path.display(),
            });
        }
        // Windows under `\\?\` reports `NotFound` when a path component is a
        // *file* rather than a missing directory. Classify that case before
        // `create_dir` so the typed contract (`NotADirectory`) stays the same
        // on every OS — the conformance suite asserts the variant, not the
        // OS errno.
        if let Some(parent) = real.parent() {
            match fs::metadata(parent) {
                Ok(meta) if !meta.is_dir() => {
                    return Err(VfsError::NotADirectory {
                        path: path.display(),
                    });
                }
                Ok(_) | Err(_) => {}
            }
        }
        // `create_dir`, never `create_dir_all`: the trait makes "I expected
        // the parent to be there" a distinct answer from "make it so", and
        // `create_dir_all` also returns `Ok` for an existing directory, which
        // would silently satisfy a caller that wanted to own a fresh one.
        fs::create_dir(&real).map_err(|err| map_io_error(&err, path))
    }

    #[cfg(windows)]
    fn mkdir_with_proof(&self, path: &VPath) -> Result<Result<MutationProof>> {
        if let Some(created) = self.create_folder_open(path) {
            return Ok(created.map_or_else(|| self.capture_mutation_proof(path), Ok));
        }
        self.mkdir(path)?;
        Ok(self.capture_mutation_proof(path))
    }

    fn delete(&self, path: &VPath, mode: DeleteMode) -> Result<()> {
        if path.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot delete the provider root".to_owned(),
            });
        }
        if mode == DeleteMode::Recursive {
            let _guard = self.lock_mutations()?;
            let bound_root = self.bind_root()?;
            let real = bound_root.resolve(path)?;
            if contains_owned_backup(&real, path)? {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "cannot recursively delete {} while it contains a private undo backup",
                        path.display()
                    ),
                });
            }
            return delete_resolved(&real, path, mode);
        }
        // Leaf `Single` and `EmptyDirectory` deletes run concurrently under
        // the shared namespace lock without redundant per-file `bind_root`
        // opens (ADR-0195), while still blocking against any exclusive undo
        // backup transition or recursive delete.
        let _guard = self.lock_mutations_shared()?;
        let real = self.resolve(path)?;
        delete_resolved(&real, path, mode)
    }

    fn delete_batch(
        &self,
        paths: &[&VPath],
        mode: DeleteMode,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Vec<Option<Result<()>>> {
        if paths.is_empty() {
            return Vec::new();
        }
        if mode == DeleteMode::Recursive {
            let mut outcomes = Vec::with_capacity(paths.len());
            for path in paths {
                if interrupted() {
                    outcomes.resize_with(paths.len(), || None);
                    break;
                }
                let res = self.delete(path, mode);
                let failed = res.is_err();
                outcomes.push(Some(res));
                if stop_on_error && failed {
                    outcomes.resize_with(paths.len(), || None);
                    break;
                }
            }
            return outcomes;
        }
        // Acquire the shared namespace lock ONCE for the entire leaf batch
        // (ADR-0195), and reuse the resolved parent prefix across contiguous
        // siblings to avoid per-file PathBuf/UTF-16 allocations and path walks.
        let _guard = match self.lock_mutations_shared() {
            Ok(guard) => guard,
            Err(err) => {
                if stop_on_error {
                    let mut out = Vec::with_capacity(paths.len());
                    out.push(Some(Err(err)));
                    out.resize_with(paths.len(), || None);
                    return out;
                }
                return paths.iter().map(|_| Some(Err(err.clone()))).collect();
            }
        };
        let mut outcomes = Vec::with_capacity(paths.len());
        let mut index = 0usize;
        #[cfg(windows)]
        let mut wide_buf: Vec<u16> = Vec::with_capacity(260);
        while index < paths.len() {
            if interrupted() {
                outcomes.resize_with(paths.len(), || None);
                break;
            }
            let first = paths[index];
            let Some((_, parent_segs)) = first.segments().split_last() else {
                outcomes.push(Some(Err(VfsError::InvalidInput {
                    message: "cannot delete the provider root".to_owned(),
                })));
                if stop_on_error {
                    outcomes.resize_with(paths.len(), || None);
                    break;
                }
                index += 1;
                continue;
            };
            // Find the contiguous run of siblings sharing `parent_segs`.
            let run_start = index;
            index += 1;
            while index < paths.len() {
                if paths[index]
                    .segments()
                    .split_last()
                    .is_some_and(|(_, segs)| segs == parent_segs)
                {
                    index += 1;
                } else {
                    break;
                }
            }
            let parent_vpath = VPath::from_segments(parent_segs.to_vec());
            let parent_real = match self.resolve(&parent_vpath) {
                Ok(real) => real,
                Err(_) => {
                    // Fall back per-path so exact error messages name each child.
                    for path in &paths[run_start..index] {
                        if interrupted() {
                            outcomes.resize_with(paths.len(), || None);
                            return outcomes;
                        }
                        let res = self
                            .resolve(path)
                            .and_then(|real| delete_resolved(&real, path, mode));
                        let failed = res.is_err();
                        outcomes.push(Some(res));
                        if stop_on_error && failed {
                            outcomes.resize_with(paths.len(), || None);
                            return outcomes;
                        }
                    }
                    continue;
                }
            };

            #[cfg(windows)]
            let prefix_len = {
                use std::os::windows::ffi::OsStrExt;
                wide_buf.clear();
                wide_buf.extend(parent_real.as_os_str().encode_wide());
                if wide_buf.last() != Some(&(b'\\' as u16)) {
                    wide_buf.push(b'\\' as u16);
                }
                wide_buf.len()
            };

            for path in &paths[run_start..index] {
                if interrupted() {
                    outcomes.resize_with(paths.len(), || None);
                    return outcomes;
                }
                let res = (|| -> Result<()> {
                    let Some((leaf, _)) = path.segments().split_last() else {
                        return Err(VfsError::InvalidInput {
                            message: "cannot delete the provider root".to_owned(),
                        });
                    };
                    let leaf_os = leaf.as_os_str();
                    check_segment(leaf_os, path)?;
                    if is_staging_name(leaf_os) {
                        return Err(VfsError::NotFound {
                            path: path.display(),
                        });
                    }
                    if crate::local_undo::is_internal_name(leaf_os) {
                        let full = parent_real.join(leaf_os);
                        if is_owned_internal_path(&full) {
                            return Err(VfsError::NotFound {
                                path: path.display(),
                            });
                        }
                    }

                    #[cfg(windows)]
                    {
                        use std::os::windows::ffi::OsStrExt;
                        wide_buf.truncate(prefix_len);
                        wide_buf.extend(leaf_os.encode_wide());
                        wide_buf.push(0);
                        let fast_res = match mode {
                            DeleteMode::Single => {
                                quickthorn_platform::fs_no_follow::remove_file_fast_wide(&wide_buf)
                            }
                            DeleteMode::EmptyDirectory => {
                                quickthorn_platform::fs_no_follow::remove_empty_dir_fast_wide(
                                    &wide_buf,
                                )
                            }
                            DeleteMode::Recursive => Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "recursive delete uses single-item path",
                            )),
                        };
                        match fast_res {
                            Ok(()) => Ok(()),
                            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                                Err(map_io_error(&err, path))
                            }
                            Err(first_err) => {
                                // Slow error classification path: handles directory
                                // symlinks/junctions under `Single`, and `NotADirectory`
                                // under `EmptyDirectory`.
                                let full = parent_real.join(leaf_os);
                                classify_delete_error(&full, path, mode, first_err)
                            }
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        let full = parent_real.join(leaf_os);
                        delete_resolved(&full, path, mode)
                    }
                })();
                let failed = res.is_err();
                outcomes.push(Some(res));
                if stop_on_error && failed {
                    outcomes.resize_with(paths.len(), || None);
                    return outcomes;
                }
            }
        }
        outcomes
    }

    /// Move `from` to `to`, refusing an existing destination unless told.
    ///
    /// The refusal and the rename are one step: the platform's no-replace
    /// rename, or `claim_then_rename` where the filesystem has none. Looking
    /// first is not enough — `std`'s rename replaces files everywhere, and on
    /// Windows even lets a directory replace a file (F54).
    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> Result<()> {
        if from.segments().is_empty() || to.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot rename the provider root".to_owned(),
            });
        }
        if is_descendant(from, to) {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "cannot move {} into its own descendant {}",
                    from.display(),
                    to.display()
                ),
            });
        }
        // On Unix, start under the shared mutation lock (ADR-0195) so parallel
        // leaf file moves execute concurrently without serializing on the
        // process lock, escalating only directory renames to exclusive.
        // On Windows NTFS, concurrent `MoveFileExW` calls across threads on
        // the same directory trigger severe kernel ERESOURCE lock convoying
        // (~20x slower on 8 threads vs 1 thread: 1,351 ms vs 66 ms measured
        // for 200 files), so hold the exclusive lock on Windows while still
        // avoiding `bind_root()` and destination pre-stat on leaf renames.
        #[cfg(not(windows))]
        let shared_guard = self.lock_mutations_shared()?;
        #[cfg(windows)]
        let _exclusive_guard = self.lock_mutations()?;
        let real_from = self.resolve(from)?;
        let real_to = self.resolve(to)?;
        // Same path: a no-op that succeeds, per the trait (POSIX agrees, and
        // the platforms do not split here).
        if real_from == real_to {
            return fs::symlink_metadata(&real_from)
                .map(|_| ())
                .map_err(|err| map_io_error(&err, from));
        }
        // `from` must exist, and the error must say so about `from`.
        let from_meta = fs::symlink_metadata(&real_from).map_err(|err| map_io_error(&err, from))?;

        // Do not scan a directory tree here. A same-provider rename carries
        // owned backup/marker pairs with their physical parent directory, so
        // they remain private without descendant work. The operation/journal
        // layer must undo or clean a later ancestor rename before addressing
        // an earlier sibling backup, restoring its recorded path first.
        if from_meta.is_dir() {
            #[cfg(not(windows))]
            let _exclusive = {
                drop(shared_guard);
                self.lock_mutations()?
            };
            let bound_root = self.bind_root()?;
            let real_from = bound_root.resolve(from)?;
            let real_to = bound_root.resolve(to)?;
            fs::symlink_metadata(&real_from).map_err(|err| map_io_error(&err, from))?;
            return rename_resolved(&real_from, &real_to, from, to, opts);
        }

        // Leaf file or symlink, under the shared lock.
        rename_resolved(&real_from, &real_to, from, to, opts)
    }

    fn rename_batch(
        &self,
        items: &[RenameBatchItem<'_>],
        opts: RenameBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Option<Vec<Option<Result<RenameBatchReport>>>> {
        if items.is_empty() {
            return Some(Vec::new());
        }
        if !opts.no_replace {
            return None;
        }
        let Ok(bound_root) = self.bind_root() else {
            return None;
        };

        let mut outcomes: Vec<Option<Result<RenameBatchReport>>> = vec![None; items.len()];
        let mut index = 0usize;
        let mut halted = false;
        while index < items.len() && !halted {
            if interrupted() {
                break;
            }
            let first = items[index];
            let (Some((_, src_parent_segs)), Some((_, dst_parent_segs))) = (
                first.source.segments().split_last(),
                first.dest.segments().split_last(),
            ) else {
                outcomes[index] = Some(Err(VfsError::FastCopyFallback {
                    message: "root rename deferred to per-item path".to_owned(),
                }));
                index += 1;
                continue;
            };
            let run_start = index;
            index += 1;
            while index < items.len() {
                let next = items[index];
                let same_parents = next
                    .source
                    .segments()
                    .split_last()
                    .is_some_and(|(_, segs)| segs == src_parent_segs)
                    && next
                        .dest
                        .segments()
                        .split_last()
                        .is_some_and(|(_, segs)| segs == dst_parent_segs);
                if same_parents {
                    index += 1;
                } else {
                    break;
                }
            }

            let src_parent_vpath = VPath::from_segments(src_parent_segs.to_vec());
            let dst_parent_vpath = VPath::from_segments(dst_parent_segs.to_vec());
            let (Ok(src_parent_os), Ok(dst_parent_os)) = (
                bound_root.resolve(&src_parent_vpath),
                bound_root.resolve(&dst_parent_vpath),
            ) else {
                for slot in &mut outcomes[run_start..index] {
                    *slot = Some(Err(VfsError::FastCopyFallback {
                        message: "parent resolution deferred to per-item path".to_owned(),
                    }));
                }
                continue;
            };

            let strong_src =
                opts.capture_identity && bound_root.strong_path_supported(first.source);

            // Always the folders first and the lock second, so that two
            // threads never wait for each other.
            #[cfg(windows)]
            let _folders = RenamingFolders::wait_for(&src_parent_os, &dst_parent_os);
            #[cfg(target_os = "linux")]
            let _lock_guard = if strong_src {
                match self.lock_mutations() {
                    Ok(guard) => Some(guard),
                    Err(err) => {
                        outcomes[run_start] = Some(Err(err));
                        break;
                    }
                }
            } else {
                None
            };
            #[cfg(target_os = "linux")]
            let _shared_guard = if !strong_src {
                match self.lock_mutations_shared() {
                    Ok(guard) => Some(guard),
                    Err(err) => {
                        outcomes[run_start] = Some(Err(err));
                        break;
                    }
                }
            } else {
                None
            };
            #[cfg(not(target_os = "linux"))]
            let _shared_guard = match self.lock_mutations_shared() {
                Ok(guard) => guard,
                Err(err) => {
                    outcomes[run_start] = Some(Err(err));
                    break;
                }
            };

            if bound_root.revalidate().is_err() {
                for slot in &mut outcomes[run_start..index] {
                    *slot = Some(Err(VfsError::FastCopyFallback {
                        message: "root revalidation deferred to per-item path".to_owned(),
                    }));
                }
                continue;
            }

            let mut any_succeeded = false;
            for (offset, item) in items[run_start..index].iter().enumerate() {
                if interrupted() {
                    halted = true;
                    break;
                }
                let abs_idx = run_start + offset;
                let (Some((src_name, _)), Some((dst_name, _))) = (
                    item.source.segments().split_last(),
                    item.dest.segments().split_last(),
                ) else {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "missing leaf segment".to_owned(),
                    }));
                    continue;
                };
                let src_os = src_name.as_os_str();
                let dst_os = dst_name.as_os_str();
                if check_segment(src_os, item.source).is_err()
                    || check_segment(dst_os, item.dest).is_err()
                    || is_staging_name(src_os)
                    || is_staging_name(dst_os)
                {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "special filename deferred to per-item path".to_owned(),
                    }));
                    continue;
                }
                let src_joined = src_parent_os.join(src_os);
                let dst_joined = dst_parent_os.join(dst_os);
                if is_owned_internal_path(&src_joined) || is_owned_internal_path(&dst_joined) {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "internal path deferred to per-item path".to_owned(),
                    }));
                    continue;
                }
                let (Ok(real_from), Ok(real_to)) =
                    (resolve_fs_path(src_joined), resolve_fs_path(dst_joined))
                else {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "path normalization deferred to per-item path".to_owned(),
                    }));
                    continue;
                };
                if real_from == real_to {
                    outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                        message: "same-path rename deferred to per-item path".to_owned(),
                    }));
                    continue;
                }

                #[cfg(windows)]
                {
                    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
                    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                    let (file, attrs, id_opt) =
                        match quickthorn_platform::fs_no_follow::open_for_rename(&real_from) {
                            Ok(opened) => opened,
                            Err(_) => {
                                outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                                    message: "source open deferred to per-item path".to_owned(),
                                }));
                                continue;
                            }
                        };
                    if (attrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) != 0 {
                        drop(file);
                        outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                            message: "non-leaf rename deferred to per-item path".to_owned(),
                        }));
                        continue;
                    }
                    let rename_res =
                        quickthorn_platform::rename_open_handle_no_replace(&file, &real_to);
                    drop(file);
                    match rename_res {
                        Ok(()) => {
                            let identity = if strong_src {
                                id_opt.map(windows_relocation_token)
                            } else {
                                None
                            };
                            any_succeeded = true;
                            outcomes[abs_idx] = Some(Ok(RenameBatchReport { identity }));
                        }
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                            outcomes[abs_idx] = Some(Err(VfsError::AlreadyExists {
                                path: item.dest.display(),
                            }));
                            if stop_on_error {
                                halted = true;
                                break;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
                            outcomes[abs_idx] = Some(Err(VfsError::CrossDevice {
                                from: item.source.display(),
                                to: item.dest.display(),
                            }));
                            halted = true;
                            break;
                        }
                        Err(_) => {
                            outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                                message: "in-handle rename deferred to per-item path".to_owned(),
                            }));
                        }
                    }
                }

                #[cfg(not(windows))]
                {
                    let Ok(meta) = fs::symlink_metadata(&real_from) else {
                        outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                            message: "source stat deferred to per-item path".to_owned(),
                        }));
                        continue;
                    };
                    if meta.is_dir() || meta.file_type().is_symlink() {
                        outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                            message: "non-leaf rename deferred to per-item path".to_owned(),
                        }));
                        continue;
                    }
                    #[cfg(target_os = "linux")]
                    let identity = if strong_src {
                        create_relocation_identity(&real_from, item.source)
                            .ok()
                            .map(relocation_identity_text)
                    } else {
                        None
                    };
                    #[cfg(not(target_os = "linux"))]
                    let identity = None;
                    match quickthorn_platform::rename_no_replace(&real_from, &real_to) {
                        Ok(()) => {
                            any_succeeded = true;
                            outcomes[abs_idx] = Some(Ok(RenameBatchReport { identity }));
                        }
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                            outcomes[abs_idx] = Some(Err(VfsError::AlreadyExists {
                                path: item.dest.display(),
                            }));
                            if stop_on_error {
                                halted = true;
                                break;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
                            outcomes[abs_idx] = Some(Err(VfsError::CrossDevice {
                                from: item.source.display(),
                                to: item.dest.display(),
                            }));
                            halted = true;
                            break;
                        }
                        Err(_) => {
                            outcomes[abs_idx] = Some(Err(VfsError::FastCopyFallback {
                                message: "rename_no_replace deferred to per-item path".to_owned(),
                            }));
                        }
                    }
                }
            }

            if strong_src && any_succeeded && !bound_root.strong_path_supported(first.source) {
                for slot in &mut outcomes[run_start..index] {
                    if let Some(Ok(report)) = slot {
                        report.identity = None;
                    }
                }
            }
        }

        Some(outcomes)
    }

    /// Watch `path` (a directory) non-recursively via the `notify` crate.
    ///
    /// Never debounces — every backend event notify hands the callback is
    /// mapped and forwarded as-is; the engine (a later phase) owns
    /// debouncing. Events notify cannot map confidently (ambiguous rename
    /// pairing, `Any`/`Other` kinds, backend errors/overflows) become
    /// [`WatchEventKind::Rescan`] for the watched directory itself, per
    /// spec.
    ///
    /// The trait only lets this return a bare [`WatchStream`] — there is no
    /// separate slot for a cancellation guard — so the `notify` watcher's
    /// teardown is folded into the stream's own lifetime via
    /// [`WatchStream::with_guard`]: dropping the returned stream drops the
    /// guard, which drops the watcher.
    fn watch(&self, path: &VPath) -> Result<WatchStream> {
        let resolved_dir = self.resolve(path)?;
        let (stream, sender, mut guard) = WatchStream::channel();

        let base = path.clone();
        #[cfg(windows)]
        let watcher = WindowsDirWatcher::start(&resolved_dir, move |event| {
            handle_windows_watch_event(&sender, &base, event);
        })
        .map_err(|err| VfsError::Io {
            message: format!("failed to watch {}: {err}", path.display()),
        })?;

        #[cfg(not(windows))]
        let watcher = {
            let callback_dir = resolved_dir.clone();
            let mut watcher = new_dir_watcher(
                &resolved_dir,
                sends_no_change_notices(&resolved_dir),
                move |result: notify::Result<notify::Event>| {
                    handle_notify_event(&sender, &base, &callback_dir, result);
                },
            )
            .map_err(|err| VfsError::Io {
                message: format!("failed to create watcher for {}: {err}", path.display()),
            })?;

            watcher
                .watch(&resolved_dir, RecursiveMode::NonRecursive)
                .map_err(|err| VfsError::Io {
                    message: format!("failed to watch {}: {err}", path.display()),
                })?;
            watcher
        };

        // Armed successfully: from here on the watcher owns OS-level
        // resources that must be released, so it counts as live. Counted
        // only now, after both fallible steps above, so an error path
        // cannot leave the counter permanently inflated.
        self.live_watchers.fetch_add(1, Ordering::AcqRel);
        let handle = WatcherHandle {
            _watcher: watcher,
            _liveness: LiveToken(Arc::clone(&self.live_watchers)),
        };

        // Dropping the handle (inside this closure) drops the watcher, which
        // stops it from emitting any further events and releases its
        // OS-level resources (e.g. the inotify fd), and then decrements
        // `live_watchers`; this runs exactly once, when `guard` — now folded
        // into `stream` below — is dropped. `dropping_watch_stream_releases_
        // the_watcher_without_hanging` asserts the counter returns to zero,
        // so leaking the watcher here (rather than dropping it) fails that
        // test instead of silently leaking an fd per `watch()` call.
        guard.set_cleanup(move || drop(handle));

        Ok(stream.with_guard(guard))
    }

    fn set_attributes(&self, path: &VPath, req: &SetAttributesRequest) -> Result<()> {
        req.validate_against(self.capabilities())?;
        if req.requests_times() {
            quickthorn_platform::file_attrs::validate_times(req.atime, req.mtime)
                .map_err(|err| map_io_error(&err, path))?;
        }
        let real = self.resolve(path)?;
        // Verify the entry exists even on an empty patch before any mutation.
        let meta = fs::symlink_metadata(&real).map_err(|err| map_io_error(&err, path))?;
        // POSIX chmod always follows symlinks; fail closed before mutating any
        // other field so a combined patch never partially updates a symlink.
        if req.posix_mode.is_some() && meta.file_type().is_symlink() {
            return Err(VfsError::Unsupported {
                op: "set_posix_mode",
            });
        }

        let win_patch = quickthorn_platform::file_attrs::WindowsAttrsPatch {
            read_only: req.read_only,
            hidden: req.hidden,
            archive: req.archive,
        };

        // Windows read-only ordering: clear read-only before timestamp updates,
        // and apply read-only after timestamp updates when setting it. Snapshot
        // previous Windows flags so a failed `set_times` restores them cleanly.
        let clear_read_only_first = req.read_only == Some(false);
        #[cfg(windows)]
        let prev_win_attrs =
            if clear_read_only_first && !win_patch.is_empty() && req.requests_times() {
                quickthorn_platform::file_attrs::read_windows_attrs(&real).ok()
            } else {
                None
            };
        if clear_read_only_first && !win_patch.is_empty() {
            quickthorn_platform::file_attrs::set_windows_attrs(&real, win_patch)
                .map_err(|err| map_io_error(&err, path))?;
        }
        if req.requests_times() {
            if let Err(err) =
                quickthorn_platform::file_attrs::set_times(&real, req.atime, req.mtime)
            {
                #[cfg(windows)]
                if let Some(prev) = prev_win_attrs {
                    let _ = quickthorn_platform::file_attrs::set_windows_attrs(
                        &real,
                        quickthorn_platform::file_attrs::WindowsAttrsPatch {
                            read_only: Some(prev.read_only),
                            hidden: Some(prev.hidden),
                            archive: Some(prev.archive),
                        },
                    );
                }
                return Err(map_io_error(&err, path));
            }
        }
        if !clear_read_only_first && !win_patch.is_empty() {
            quickthorn_platform::file_attrs::set_windows_attrs(&real, win_patch)
                .map_err(|err| map_io_error(&err, path))?;
        }
        if let Some(mode) = req.posix_mode {
            quickthorn_platform::file_attrs::set_posix_mode(&real, mode)
                .map_err(|err| map_io_error(&err, path))?;
        }
        Ok(())
    }

    fn project_os_path(&self, path: &VPath) -> Result<PathBuf> {
        if !self.root.is_absolute() {
            return Err(VfsError::InvalidInput {
                message: "native projection requires an absolute provider root".into(),
            });
        }
        let mut real = self.root.clone();
        for segment in path.segments() {
            #[cfg(windows)]
            if !valid_windows_component(segment.as_os_str()) {
                return Err(VfsError::InvalidInput {
                    message: "native projection requires a valid Windows filename component".into(),
                });
            }
            let mut components = Path::new(segment.as_os_str()).components();
            if !matches!(components.next(), Some(std::path::Component::Normal(name)) if name == segment.as_os_str())
                || components.next().is_some()
                || segment.as_os_str().as_encoded_bytes().contains(&0)
            {
                return Err(VfsError::InvalidInput {
                    message: "native projection requires exact normal path components".into(),
                });
            }
            real.push(segment.as_os_str());
        }
        resolve_fs_path(real).map_err(|error| VfsError::Io {
            message: error.to_string(),
        })
    }

    fn to_os_path(&self, path: &VPath) -> Result<PathBuf> {
        self.resolve(path)
    }

    fn is_direct_local_subtree(&self, _path: &VPath) -> bool {
        true
    }

    fn native_path_to_relative(&self, path: &Path) -> Result<VPath> {
        let root = self.resolve(&VPath::root())?;
        let relative = path
            .strip_prefix(&root)
            .map_err(|_| VfsError::InvalidInput {
                message: "native folder is outside the original local provider root".into(),
            })?;
        let mut segments = Vec::new();
        for component in relative.components() {
            let std::path::Component::Normal(name) = component else {
                return Err(VfsError::InvalidInput {
                    message: "unsafe native folder component".into(),
                });
            };
            segments.push(VfsName::from(name.to_os_string()));
        }
        let relative = VPath::from_segments(segments);
        if self.resolve(&relative)? != path {
            return Err(VfsError::InvalidInput {
                message: "native folder does not round trip through the original provider".into(),
            });
        }
        Ok(relative)
    }
}

/// Whether `dir` is on a volume that never reports changes. The 9p volumes
/// that carry Windows drives into WSL accept a watch and stay silent (F52).
#[cfg(target_os = "linux")]
fn sends_no_change_notices(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: statfs is a plain C output structure, valid when zeroed.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: the path is NUL terminated and the output buffer is live.
    let found = unsafe { libc::statfs(path.as_ptr(), &mut stat) } == 0;
    // The width of `f_type` differs between targets.
    found && stat.f_type as u32 == 0x0102_1997
}
#[cfg(not(any(windows, target_os = "linux")))]
fn sends_no_change_notices(_: &Path) -> bool {
    false
}

/// The system's own watcher, or one that looks at the folder every two seconds.
// ponytail: each look reads every entry's date, so a huge folder on such a
// volume costs a steady trickle of reads, and a change that leaves the date
// the same or older is missed until the next refresh.
#[cfg(not(windows))]
fn new_dir_watcher(
    dir: &Path,
    look_regularly: bool,
    mut on_event: impl FnMut(notify::Result<notify::Event>) + Send + 'static,
) -> notify::Result<Box<dyn Watcher + Send>> {
    if !look_regularly {
        return Ok(Box::new(notify::recommended_watcher(on_event)?));
    }
    // Links are not followed: a broken one would report an error every time.
    let config = notify::Config::default()
        .with_poll_interval(std::time::Duration::from_secs(2))
        .with_follow_symlinks(false);
    // The folder's own date moves with every change inside it. The entry is
    // reported too, and a report for the folder would relist all of it.
    let dir = dir.to_path_buf();
    let watcher = notify::PollWatcher::new(
        move |event: notify::Result<notify::Event>| {
            if !matches!(&event, Ok(event) if event.kind.is_modify() && event.paths == [dir.clone()])
            {
                on_event(event);
            }
        },
        config,
    )?;
    Ok(Box::new(watcher))
}

/// Map one raw `notify` callback invocation to zero or more [`WatchEvent`]s,
/// sending each via `sender`.
///
/// - `Create(_)` -> `Created`, `Remove(_)` -> `Deleted`, `Modify(Data(_) |
///   Metadata(_) | Any)` -> `Modified`: forwarded per affected path.
/// - `Modify(Name(From))` -> `Deleted` (old name), `Modify(Name(To))` ->
///   `Created` (new name): the two halves of a rename notify reports
///   unambiguously.
/// - `Modify(Name(Both))` carrying exactly two paths -> the same
///   `Deleted`/`Created` pair, in that order: notify documents `Both`'s
///   paths as `(from, to)`, so nothing is guessed. (inotify raises all three
///   for one rename; the listing's debounce window folds per name, so the
///   pair is applied once.)
/// - Anything else notify cannot map confidently — `Modify(Name(Both))` with
///   any other path count, `Modify(Name(Other | Any))`, top-level
///   `Any`/`Other`, or a backend error/overflow — becomes a single `Rescan`
///   for the watched directory (`base`), never a guess.
#[cfg(windows)]
fn handle_windows_watch_event(sender: &WatchSender, base: &VPath, event: DirWatchEvent) {
    let (name, kind) = match event {
        DirWatchEvent::Created(name) => (name, WatchEventKind::Created),
        DirWatchEvent::Deleted(name) => (name, WatchEventKind::Deleted),
        DirWatchEvent::Modified(name) => (name, WatchEventKind::Modified),
        DirWatchEvent::Rescan => {
            sender.send(Ok(rescan_event(base)));
            return;
        }
    };
    if is_staging_name(&name) {
        return;
    }
    let mut child = base.clone();
    child.push(VfsName::from(name));
    sender.send(Ok(WatchEvent { path: child, kind }));
}

#[cfg(any(not(windows), test))]
fn handle_notify_event(
    sender: &WatchSender,
    base: &VPath,
    resolved_dir: &Path,
    result: notify::Result<notify::Event>,
) {
    let event = match result {
        Ok(event) => event,
        // Backend error (includes overflow/rescan-like conditions): we lost
        // confidence in the watch, tell the caller to re-list.
        Err(_err) => {
            sender.send(Ok(rescan_event(base)));
            return;
        }
    };

    match event.kind {
        EventKind::Create(_) => emit_for_paths(
            sender,
            base,
            resolved_dir,
            &event.paths,
            WatchEventKind::Created,
        ),
        EventKind::Remove(_) => emit_for_paths(
            sender,
            base,
            resolved_dir,
            &event.paths,
            WatchEventKind::Deleted,
        ),
        // `Modify(Any)` names its path as surely as `Data`/`Metadata` do; it is
        // all Windows' backend ever reports for `FILE_ACTION_MODIFIED`
        // (including a directory's own timestamp bump when a child moves in).
        // A re-stat of that path is no guess, whereas a `Rescan` would move the
        // enumeration epoch and drop every owed cursor landing with it.
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_) | ModifyKind::Any) => {
            emit_for_paths(
                sender,
                base,
                resolved_dir,
                &event.paths,
                WatchEventKind::Modified,
            )
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => emit_for_paths(
            sender,
            base,
            resolved_dir,
            &event.paths,
            WatchEventKind::Deleted,
        ),
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => emit_for_paths(
            sender,
            base,
            resolved_dir,
            &event.paths,
            WatchEventKind::Created,
        ),
        // The one rename shape that carries both halves at once. `notify`
        // documents the order — "The paths should be provided in this exact
        // order (from, to)" — so this is read, not guessed, and it splits
        // into exactly the pair `From`/`To` produce separately. Escalating it
        // to a `Rescan` instead would supersede every other event in its
        // debounce batch (including that very pair) and move the enumeration
        // epoch, which loses the cursor its renamed row.
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if event.paths.len() == 2 => {
            emit_for_paths(
                sender,
                base,
                resolved_dir,
                &event.paths[..1],
                WatchEventKind::Deleted,
            );
            emit_for_paths(
                sender,
                base,
                resolved_dir,
                &event.paths[1..],
                WatchEventKind::Created,
            );
        }
        // A `Both` with any other path count, and `Any`/`Other`: notify
        // itself can't (or didn't) disambiguate old-vs-new, so guessing which
        // path is which would be wrong more often than not.
        EventKind::Modify(ModifyKind::Name(_))
        | EventKind::Modify(ModifyKind::Other)
        | EventKind::Any
        | EventKind::Other => sender.send(Ok(rescan_event(base))),
        // Access(_) and any future variants: not a content/structure change
        // this API promises to report; ignore rather than guess.
        _ => {}
    }
}

fn rescan_event(base: &VPath) -> WatchEvent {
    WatchEvent {
        path: base.clone(),
        kind: WatchEventKind::Rescan,
    }
}

/// Map each raw OS path in a notify event to a [`VPath`] under the watched
/// directory and send one [`WatchEvent`] per path.
///
/// - A path with no parent component, or whose parent isn't exactly
///   `resolved_dir`, can't be attributed to the watched directory (the
///   non-recursive watch should already guarantee this never happens; this
///   is belt-and-suspenders against surprising backend behavior) — mapped to
///   `Rescan` rather than guessed at.
/// - An event with no paths at all can't be attributed to anything either —
///   same treatment.
#[cfg(any(not(windows), test))]
fn emit_for_paths(
    sender: &WatchSender,
    base: &VPath,
    resolved_dir: &Path,
    paths: &[PathBuf],
    kind: WatchEventKind,
) {
    if paths.is_empty() {
        sender.send(Ok(rescan_event(base)));
        return;
    }
    for event_path in paths {
        // Staging files are this provider's own in-flight writes, hidden from
        // `list` (ADR-0014) and refused by `resolve`. Reporting them made the
        // listing re-stat a name `metadata` cannot see and rescan the folder.
        if event_path.file_name().is_some_and(is_staging_name) {
            continue;
        }
        match child_vpath(resolved_dir, base, event_path) {
            Some(child) => sender.send(Ok(WatchEvent { path: child, kind })),
            // Couldn't map this OS path back to a VPath under the watched
            // dir at all — surface it as `Rescan` rather than guess or
            // silently drop it (spec: "on failure → Rescan").
            None => sender.send(Ok(rescan_event(base))),
        }
    }
}

/// Build the [`VPath`] for `event_path` as an immediate child of
/// `resolved_dir` (the directory actually being watched), or `None` if
/// `event_path` isn't exactly that — a directly-watched, non-recursive
/// child.
#[cfg(any(not(windows), test))]
fn child_vpath(resolved_dir: &Path, base: &VPath, event_path: &Path) -> Option<VPath> {
    let file_name = event_path.file_name()?;
    if event_path.parent()? != resolved_dir {
        return None;
    }
    let mut child = base.clone();
    child.push(VfsName::from(file_name));
    Some(child)
}

/// Type a no-replace fast copy that ran without its pre-checks and failed
/// with a plain I/O error, the way those pre-checks would have refused it —
/// in their order: a missing or directory source, then a missing or
/// non-directory destination parent (named by its OS path, as the parent
/// pre-check in `local_fast_copy` names it). A directory at the destination
/// is typed by the publish itself. Interrupts, fallback signals and already
/// typed outcomes pass through untouched.
fn type_unchecked_copy_failure(
    err: VfsError,
    source: &VPath,
    source_os: &Path,
    dest_os: &Path,
) -> VfsError {
    if !matches!(err, VfsError::Io { .. }) {
        return err;
    }
    match fs::symlink_metadata(source_os) {
        Err(source_err) => return map_io_error(&source_err, source),
        Ok(meta) if meta.is_dir() => {
            return VfsError::IsADirectory {
                path: source.display(),
            }
        }
        Ok(_) => {}
    }
    dest_os
        .parent()
        .and_then(|parent| {
            crate::local_write::parent_refusal(parent, || parent.display().to_string())
        })
        .unwrap_or(err)
}

/// How a path's *parent* should be spelled in an error about it.
///
/// `write("/missing/b.txt")` fails because `/missing` is absent, so naming
/// `/missing/b.txt` in the error would send the reader looking for the wrong
/// thing.
fn parent_display(path: &VPath) -> String {
    let segments = path.segments();
    let parent = VPath::from_segments(segments[..segments.len().saturating_sub(1)].to_vec());
    parent.display()
}

/// Is `to` strictly beneath `from`?
///
/// Segment-wise rather than on the rendered strings: `/a` must not be judged
/// a prefix of `/ab`, and comparing display forms would say it is.
fn is_descendant(from: &VPath, to: &VPath) -> bool {
    let (from, to) = (from.segments(), to.segments());
    to.len() > from.len() && to[..from.len()] == *from
}

fn rename_resolved(
    real_from: &Path,
    real_to: &Path,
    from: &VPath,
    to: &VPath,
    opts: RenameOptions,
) -> Result<()> {
    let occupied_by_directory = || fs::symlink_metadata(real_to).is_ok_and(|meta| meta.is_dir());
    let occupied = || VfsError::AlreadyExists { path: to.display() };
    let renamed = if opts.overwrite {
        // A directory destination is never replaced, even with `overwrite`:
        // discarding a whole tree is not something a flag should buy.
        if occupied_by_directory() {
            return Err(occupied());
        }
        fs::rename(real_from, real_to)
    } else {
        crate::local_write::rename_or_claim(
            real_from,
            real_to,
            quickthorn_platform::rename_no_replace,
        )
    };
    renamed.map_err(|err| match err.kind() {
        io::ErrorKind::AlreadyExists if !opts.overwrite => occupied(),
        // `EXDEV` is the one rename failure that is not a failure: the
        // engine answers it by copying instead. Mapped here rather than
        // left as `Io` so that a caller can tell it apart from a
        // permission denial without matching on message text.
        io::ErrorKind::CrossesDevices => VfsError::CrossDevice {
            from: from.display(),
            to: to.display(),
        },
        _ if !opts.overwrite && occupied_by_directory() => occupied(),
        _ => map_io_error(&err, to),
    })
}

fn classify_delete_error(
    real: &Path,
    path: &VPath,
    mode: DeleteMode,
    first_err: io::Error,
) -> Result<()> {
    match mode {
        DeleteMode::Single => {
            // Only stat on failure: directories (and directory symlinks on
            // Windows) refuse file unlinking and need `fs::remove_dir`.
            if let Ok(meta) = fs::symlink_metadata(real) {
                if meta.is_dir() {
                    return fs::remove_dir(real).map_err(|err| map_io_error(&err, path));
                }
            }
            Err(map_io_error(&first_err, path))
        }
        DeleteMode::EmptyDirectory => {
            if let Ok(meta) = fs::symlink_metadata(real) {
                if !meta.is_dir() {
                    return Err(VfsError::NotADirectory {
                        path: path.display(),
                    });
                }
            }
            Err(map_io_error(&first_err, path))
        }
        DeleteMode::Recursive => Err(map_io_error(&first_err, path)),
    }
}

fn delete_resolved(real: &Path, path: &VPath, mode: DeleteMode) -> Result<()> {
    match mode {
        DeleteMode::Single => match quickthorn_platform::fs_no_follow::remove_file_fast(real) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Err(map_io_error(&err, path)),
            Err(first_err) => classify_delete_error(real, path, mode, first_err),
        },
        DeleteMode::EmptyDirectory => match fs::remove_dir(real) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Err(map_io_error(&err, path)),
            Err(first_err) => classify_delete_error(real, path, mode, first_err),
        },
        DeleteMode::Recursive => {
            let meta = fs::symlink_metadata(real).map_err(|err| map_io_error(&err, path))?;
            // A symlink is removed as a link, never followed — deleting a link to a
            // directory must not delete the directory.
            if meta.is_dir() {
                fs::remove_dir_all(real)
            } else {
                fs::remove_file(real)
            }
            .map_err(|err| map_io_error(&err, path))
        }
    }
}

/// Map an [`io::Error`] to the typed [`VfsError`] the trait names for it.
///
/// Every arm here exists because the conformance suite asserts that *variant*
/// for that situation, and a provider that answered `Io` for all of them would
/// be indistinguishable from one that had no idea what went wrong — the caller
/// could not tell "already there" from "the disk is on fire", which is the
/// difference between offering to overwrite and giving up.
///
/// The `io_error_more` kinds (`NotADirectory`, `IsADirectory`,
/// `DirectoryNotEmpty`) are stable since Rust 1.83; the toolchain is pinned
/// well past that.
fn map_io_error(err: &io::Error, path: &VPath) -> VfsError {
    match err.kind() {
        io::ErrorKind::PermissionDenied => VfsError::AccessDenied {
            path: path.display(),
        },
        io::ErrorKind::NotFound => VfsError::NotFound {
            path: path.display(),
        },
        io::ErrorKind::AlreadyExists => VfsError::AlreadyExists {
            path: path.display(),
        },
        io::ErrorKind::DirectoryNotEmpty => VfsError::DirectoryNotEmpty {
            path: path.display(),
        },
        io::ErrorKind::NotADirectory => VfsError::NotADirectory {
            path: path.display(),
        },
        io::ErrorKind::IsADirectory => VfsError::IsADirectory {
            path: path.display(),
        },
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidFilename => VfsError::InvalidInput {
            message: format!("{}: {err}", path.display()),
        },
        _ => VfsError::Io {
            message: format!("{}: {err}", path.display()),
        },
    }
}

#[cfg(test)]
#[path = "favorite_local_error_tests.rs"]
mod favorite_error_contract_tests;

#[cfg(test)]
thread_local! {
    static ENTRY_METADATA_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Classify a node's [`FileType`] from its (non-following) metadata. For
/// symlinks, resolves the target kind via a separate `fs::metadata` call
/// (which follows the link) — a missing/unresolvable target yields `None`
/// per [`FileType::Symlink`]'s documented broken-link representation. This
/// also covers a symlink cycle (`a -> b -> a`): the following `fs::metadata`
/// call returns `ELOOP`, `.ok()` turns that into `None`, and no additional
/// traversal is ever attempted — so cyclic symlinks terminate the same way
/// broken ones do, never hanging or erroring the caller.
///
/// `real` is a CLOSURE, not a `&Path`, because only the symlink branch needs
/// the node's full path and materializing one costs a `PathBuf` allocation
/// per entry. On the enumeration hot path (`std::fs::DirEntry::path()`,
/// called for all 100k entries of a stress directory) that allocation
/// measured ~44 ms of the ~190 ms listing — pure waste for the overwhelmingly
/// common non-symlink entry.
fn classify_file_type(real: impl FnOnce() -> PathBuf, meta: &fs::Metadata) -> FileType {
    if meta.file_type().is_symlink() {
        symlink_type(&real())
    } else if meta.is_dir() {
        FileType::Dir
    } else {
        FileType::File
    }
}

// Both listing metadata reads use this boundary: the directory entry's own
// sample and, only for links, the lookup of the target's kind.
fn read_listing_metadata(
    lookup: impl FnOnce() -> io::Result<fs::Metadata>,
) -> io::Result<fs::Metadata> {
    #[cfg(test)]
    ENTRY_METADATA_LOOKUPS.with(|calls| calls.set(calls.get() + 1));
    lookup()
}

fn symlink_type(path: &Path) -> FileType {
    let target = read_listing_metadata(|| fs::metadata(path))
        .ok()
        .map(|target_meta| {
            if target_meta.is_dir() {
                TargetKind::Dir
            } else {
                TargetKind::File
            }
        });
    FileType::Symlink { target }
}

#[cfg(windows)]
fn open_bulk_reader(dir: &Path) -> io::Result<BulkDirReader> {
    #[cfg(test)]
    if windows_bulk_listing_tests::SMALL_BUFFER_QUERIES
        .get()
        .is_some()
    {
        return BulkDirReader::with_buffer_size(dir, 4096);
    }
    BulkDirReader::open(dir)
}

#[cfg(all(windows, test))]
enum WindowsEntry {
    Bulk(RawDirEntry),
    // The Windows std entry contains a full WIN32_FIND_DATAW. Keep bulk items compact.
    Standard(Box<fs::DirEntry>),
}

#[cfg(all(windows, test))]
fn windows_listing_source(
    dir: PathBuf,
    mut next_bulk: impl FnMut() -> (Option<io::Result<RawDirEntry>>, usize),
) -> impl Iterator<Item = io::Result<WindowsEntry>> {
    let mut fallback: Option<fs::ReadDir> = None;
    let mut first = true;
    std::iter::from_fn(move || {
        if fallback.is_none() {
            let (item, queries) = next_bulk();
            let item = item?;
            let refused = std::mem::take(&mut first)
                && queries == 1
                && item.as_ref().is_err_and(is_bulk_query_unsupported);
            if !refused {
                return Some(item.map(WindowsEntry::Bulk));
            }
            fallback = match fs::read_dir(&dir) {
                Ok(entries) => Some(entries),
                Err(err) => return Some(Err(err)),
            };
        }
        fallback
            .as_mut()?
            .next()
            .map(|item| item.map(|entry| WindowsEntry::Standard(Box::new(entry))))
    })
}

#[cfg(windows)]
fn is_listed_local_entry(ownership_dir: &Path, entry: &DirEntry) -> bool {
    let name = entry.name.as_os_str();
    // Both `.quickthorn-staging.*` and `.quickthorn-undo-*` names start with `.`.
    if name.as_encoded_bytes().first() != Some(&b'.') {
        return true;
    }
    !is_staging_name(name)
        && (!is_internal_name(name) || !is_owned_internal_path(&ownership_dir.join(name)))
}

/// Chunked Windows directory stream filler: each pull executes at most one
/// `FileFullDirectoryInfo` kernel query via [`BulkDirReader::next_batch_into`],
/// filters Quickthorn-owned internal/staging names inline, and fills the caller's
/// recycled `Vec<Result<DirEntry>>` directly without intermediate vectors.
#[cfg(windows)]
fn windows_listing_chunk_filler(
    dir: PathBuf,
    mut reader: BulkDirReader,
    liveness: Arc<()>,
    dirs_only: bool,
) -> impl FnMut(&mut Vec<Result<DirEntry>>) -> bool {
    const NAME_SURROGATE: u32 = 0x2000_0000;
    let mut fallback: Option<fs::ReadDir> = None;
    let mut first = true;
    let mut done = false;
    move |out: &mut Vec<Result<DirEntry>>| {
        let _keep = &liveness;
        if done {
            return false;
        }
        loop {
            if let Some(read_dir) = fallback.as_mut() {
                let start = out.len();
                out.reserve(64);
                let mut read_any = false;
                for item in read_dir.by_ref().take(64) {
                    read_any = true;
                    let mapped = entry_result_from_fs(item);
                    if mapped.as_ref().map_or(true, |entry| {
                        (!dirs_only
                            || matches!(
                                entry.metadata.file_type,
                                FileType::Dir | FileType::Symlink { .. }
                            ))
                            && is_listed_local_entry(&dir, entry)
                    }) {
                        out.push(mapped);
                    }
                }
                if !read_any {
                    done = true;
                    return false;
                }
                // Under `dirs_only`, yield even an empty filtered chunk so the
                // pump/batch loop observes cancellation and updates progress on
                // file-heavy folders.
                if out.len() > start || dirs_only {
                    return true;
                }
                continue;
            }
            let start = out.len();
            let batch_result = if dirs_only {
                reader.next_kernel_batch_raw_into(out, |view| {
                    if (view.attributes & FILE_ATTRIBUTE_DIRECTORY == 0)
                        && !(view.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                            && view.reparse_tag & NAME_SURROGATE != 0)
                    {
                        return None;
                    }
                    let entry = raw_dir_entry_to_dir_entry(&dir, view.to_raw_entry());
                    is_listed_local_entry(&dir, &entry).then_some(Ok(entry))
                })
            } else {
                reader.next_batch_raw_into(out, |view| {
                    let entry = raw_dir_entry_to_dir_entry(&dir, view.to_raw_entry());
                    is_listed_local_entry(&dir, &entry).then_some(Ok(entry))
                })
            };
            let queries = reader.queries();
            #[cfg(test)]
            windows_bulk_listing_tests::SMALL_BUFFER_QUERIES.with(|observed| {
                if observed.get().is_some() {
                    observed.set(Some(queries));
                }
            });
            match batch_result {
                Ok(true) => {
                    first = false;
                    if out.len() > start || dirs_only {
                        return true;
                    }
                }
                Ok(false) => {
                    done = true;
                    return false;
                }
                Err(error) => {
                    let refused = std::mem::take(&mut first)
                        && queries == 1
                        && is_bulk_query_unsupported(&error);
                    if refused {
                        match fs::read_dir(&dir) {
                            Ok(entries) => {
                                fallback = Some(entries);
                                continue;
                            }
                            Err(err) => {
                                done = true;
                                out.push(entry_result_from_fs(Err(err)));
                                return true;
                            }
                        }
                    }
                    done = true;
                    out.push(entry_result_from_fs(Err(error)));
                    return true;
                }
            }
        }
    }
}

#[cfg(windows)]
fn raw_dir_entry_to_dir_entry(dir: &Path, raw: RawDirEntry) -> DirEntry {
    const NAME_SURROGATE: u32 = 0x2000_0000;
    let file_type = if raw.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && raw.reparse_tag & NAME_SURROGATE != 0
    {
        symlink_type(&dir.join(&*raw.name))
    } else if raw.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        FileType::Dir
    } else {
        FileType::File
    };
    DirEntry {
        name: VfsName::from(raw.name),
        metadata: Metadata {
            attributes: windows_entry_attributes(raw.attributes),
            object_identity: None,
            file_type,
            is_hidden: raw.attributes & FILE_ATTRIBUTE_HIDDEN != 0,
            size: raw.size,
            mtime: filetime_secs(raw.last_write),
            extras: None,
        },
    }
}

#[cfg(all(windows, test))]
fn windows_listing_entry(dir: &Path, item: io::Result<WindowsEntry>) -> Result<DirEntry> {
    let raw = match item {
        Ok(WindowsEntry::Bulk(entry)) => entry,
        Ok(WindowsEntry::Standard(entry)) => return entry_result_from_fs(Ok(*entry)),
        Err(error) => return entry_result_from_fs(Err(error)),
    };
    Ok(raw_dir_entry_to_dir_entry(dir, raw))
}

#[cfg(windows)]
fn filetime_secs(ticks: i64) -> Option<i64> {
    const WINDOWS_EPOCH_OFFSET_SECS: u64 = 11_644_473_600;
    let ticks = u64::try_from(ticks).ok()?;
    let secs = (ticks / 10_000_000).checked_sub(WINDOWS_EPOCH_OFFSET_SECS)?;
    i64::try_from(secs).ok()
}

/// Map one raw `read_dir` item to a listing item, exactly as the previous
/// serial `read_dir.map(..)` adapter did.
///
/// A free `fn` (not a closure) deliberately: it is handed to
/// [`parallel_map`], which needs it to be `Send + Sync + 'static`, and this
/// way that is structural rather than a property of whatever a closure
/// happened to capture. This is where the per-entry `stat` actually
/// happens, so this is the body that runs on the pool's worker threads.
fn entry_result_from_fs(item: io::Result<fs::DirEntry>) -> Result<DirEntry> {
    match item {
        Ok(entry) => dir_entry_from_fs(&entry),
        Err(err) => Err(VfsError::Io {
            message: err.to_string(),
        }),
    }
}

/// Build a [`DirEntry`] from a `std::fs::DirEntry`, taking metadata from the
/// entry itself (`DirEntry::metadata`, which does not follow symlinks) —
/// no additional stat beyond what `read_dir` already provides, except the
/// one extra `fs::metadata` call `classify_file_type` makes for symlinks to
/// resolve their target kind.
fn dir_entry_from_fs(entry: &fs::DirEntry) -> Result<DirEntry> {
    let file_name = entry.file_name();
    let meta = read_listing_metadata(|| entry.metadata()).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => VfsError::NotFound {
            path: file_name.to_string_lossy().into_owned(),
        },
        _ => VfsError::Io {
            message: err.to_string(),
        },
    })?;
    let hidden = is_hidden(&file_name, &meta);
    let file_type = classify_file_type(|| entry.path(), &meta);
    Ok(DirEntry {
        name: VfsName::from(file_name),
        metadata: Metadata {
            attributes: local_entry_attributes(&meta),
            object_identity: local_object_identity(&meta),
            file_type,
            is_hidden: hidden,
            size: meta.len(),
            mtime: mtime_secs(&meta),
            extras: None,
        },
    })
}

#[cfg(windows)]
fn windows_entry_attributes(bits: u32) -> EntryAttributes {
    EntryAttributes {
        readonly: Some(bits & FILE_ATTRIBUTE_READONLY != 0),
        system: Some(bits & FILE_ATTRIBUTE_SYSTEM != 0),
        executable: None,
    }
}

/// Derive flags from the same metadata sample used to classify the entry.
fn local_entry_attributes(_meta: &fs::Metadata) -> EntryAttributes {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        windows_entry_attributes(_meta.file_attributes())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        EntryAttributes::from_posix_mode(_meta.mode(), _meta.is_file())
    }
    #[cfg(not(any(windows, unix)))]
    {
        EntryAttributes::default()
    }
}

/// Rename-stable node identity from the worker's existing metadata sample.
fn local_object_identity(meta: &fs::Metadata) -> Option<crate::ObjectIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Inodes can be reused after removal. Birth time distinguishes that
        // new object and, unlike ctime, survives a rename. No extra stat or
        // content read: this uses the worker's existing metadata observation.
        let birth = meta
            .created()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(crate::ObjectIdentity([
            meta.dev(),
            meta.ino(),
            birth.as_secs(),
            u64::from(birth.subsec_nanos()),
        ]))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Modification time as Unix epoch seconds, or `None` when unavailable
/// (platform doesn't support it, or the timestamp predates the epoch).
fn mtime_secs(meta: &fs::Metadata) -> Option<i64> {
    unix_seconds(meta.modified().ok()?)
}

fn unix_seconds(time: std::time::SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
}

/// Whether an entry is "hidden", unified across `list()` and `metadata()`
/// call sites:
///
/// - Unix: dotfile convention — `entry_name`'s first byte is `.`. The
///   metadata argument is unused (Unix has no hidden attribute bit).
/// - Windows: `FILE_ATTRIBUTE_HIDDEN` (`0x2`) on `meta` — the node's own
///   (non-following) attributes, since callers pass `symlink_metadata`/
///   `DirEntry::metadata` semantics. `entry_name` is unused: dotfiles on
///   Windows are deliberately NOT hidden, only the attribute counts.
///
/// `meta` is `symlink_metadata`-flavored (never follows symlinks), so a
/// hidden symlink is reported hidden by its own attribute/name, not the
/// target's.
#[cfg(unix)]
fn is_hidden(entry_name: &OsStr, _meta: &fs::Metadata) -> bool {
    use std::os::unix::ffi::OsStrExt;
    entry_name.as_bytes().first() == Some(&b'.')
}

#[cfg(windows)]
fn is_hidden(_entry_name: &OsStr, meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(not(any(unix, windows)))]
fn is_hidden(_entry_name: &OsStr, _meta: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::time::{Duration, Instant};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    #[test]
    fn standard_listing_attribute_lookups_match_the_enumerated_entries() {
        let temp = tempfile::tempdir().unwrap();
        let names = ["first", "second"];
        for name in names {
            fs::write(temp.path().join(name), b"").unwrap();
        }
        let lookups_before = ENTRY_METADATA_LOOKUPS.get();
        let entries = fs::read_dir(temp.path())
            .unwrap()
            .map(entry_result_from_fs)
            .collect::<Result<Vec<_>>>()
            .unwrap();

        assert_eq!(entries.len(), names.len());
        assert_eq!(ENTRY_METADATA_LOOKUPS.get() - lookups_before, entries.len());
    }

    /// Another job can change the folders on the way while an undo waits for
    /// its turn.
    #[cfg(windows)]
    #[test]
    fn a_waiting_relocation_does_not_follow_a_junction_put_in_its_way() {
        let temp = tempfile::tempdir().unwrap();
        let (there, elsewhere) = (temp.path().join("there"), temp.path().join("elsewhere"));
        fs::create_dir(&there).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        fs::write(temp.path().join("moved.txt"), b"content").unwrap();
        let provider = LocalProvider::new(temp.path().to_path_buf());
        let (moved, original) = (vp("/moved.txt"), vp("/there/original.txt"));
        let identity = provider.capture_relocation_identity(&moved).unwrap();
        let tag = UndoBackupTag::new("waiting-relocation").unwrap();

        let other_job = provider.lock_mutations().unwrap();
        std::thread::scope(|scope| {
            let undo = scope.spawn(|| {
                provider.relocate_if_identity_matches(&moved, &original, &identity, &tag)
            });
            std::thread::sleep(Duration::from_millis(300));
            fs::remove_dir(&there).unwrap();
            let made = std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J", "there", "elsewhere"])
                .current_dir(temp.path())
                .output()
                .unwrap();
            assert!(made.status.success());
            drop(other_job);
            assert!(!matches!(
                undo.join().unwrap(),
                Ok(GuardedRelocationOutcome::Relocated)
            ));
        });
        assert!(temp.path().join("moved.txt").exists());
        assert!(!elsewhere.join("original.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_listing_attributes_use_the_link_sample() {
        use quickthorn_platform::file_attrs::{set_windows_attrs, WindowsAttrsPatch};

        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("locked");
        let link = temp.path().join("link");
        fs::write(&target, b"").unwrap();
        std::os::windows::fs::symlink_file(&target, &link).unwrap();
        let set_read_only = |read_only| {
            set_windows_attrs(
                &target,
                WindowsAttrsPatch {
                    read_only: Some(read_only),
                    ..Default::default()
                },
            )
            .unwrap();
        };
        set_read_only(true);
        let provider = LocalProvider::new(temp.path().to_owned());
        let target_flags = provider.metadata(&vp("/locked")).unwrap().attributes;
        let link_flags = provider.metadata(&vp("/link")).unwrap().attributes;
        let entry = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap())
            .find(|entry| entry.file_name() == "link")
            .unwrap();
        let listed = dir_entry_from_fs(&entry).unwrap();
        set_read_only(false);

        assert_eq!(target_flags.readonly, Some(true));
        assert_eq!(link_flags.readonly, Some(false));
        assert_eq!(listed.metadata.attributes, link_flags);
    }

    #[cfg(unix)]
    #[test]
    fn unix_listing_attributes_use_the_link_sample() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let cases = [
            ("locked", 0o555, true, true, true),
            ("plain", 0o644, true, false, false),
            ("group-writable", 0o671, true, false, true),
            ("directory", 0o755, false, false, false),
        ];
        for (name, mode, file, _, _) in cases {
            let path = temp.path().join(name);
            if file {
                fs::write(&path, b"").unwrap();
            } else {
                fs::create_dir(&path).unwrap();
            }
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }

        let link = temp.path().join("link");
        std::os::unix::fs::symlink("locked", &link).unwrap();
        let link_mode = fs::symlink_metadata(&link).unwrap().permissions().mode();
        let link_flags = EntryAttributes {
            readonly: Some(link_mode & 0o222 == 0),
            system: None,
            executable: Some(false),
        };

        let provider = LocalProvider::new(temp.path().to_path_buf());
        let listed = provider
            .list(&VPath::root(), ListOptions::default())
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.name.display(), entry.metadata.attributes)
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(listed["link"], link_flags);
        assert_eq!(
            provider.metadata(&vp("/link")).unwrap().attributes,
            link_flags
        );
        assert_ne!(listed["link"], listed["locked"]);

        for (name, _, _, readonly, executable) in cases {
            let metadata = provider.metadata(&vp(&format!("/{name}"))).unwrap();
            assert_eq!(listed[name], metadata.attributes);
            assert_eq!(metadata.attributes.readonly, Some(readonly), "{name}");
            assert_eq!(metadata.attributes.system, None, "{name}");
            assert_eq!(metadata.attributes.executable, Some(executable), "{name}");
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn project_places_strict_metadata_never_looks_up_the_link_target() {
        let root = tempfile::tempdir().expect("owned strict metadata fixture");
        let target = root.path().join("target");
        fs::write(&target, b"private target bytes").expect("target file");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, root.path().join("link")).expect("native symlink");
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&target, root.path().join("link"))
            .expect("native symlink; no privilege skip");
        let local = LocalProvider::new(root.path().to_owned());
        ENTRY_METADATA_LOOKUPS.with(|calls| calls.set(0));
        assert_eq!(
            local
                .metadata(&vp("/link"))
                .expect("ordinary metadata")
                .file_type,
            FileType::Symlink {
                target: Some(TargetKind::File)
            },
        );
        assert_eq!(ENTRY_METADATA_LOOKUPS.with(std::cell::Cell::get), 1);
        ENTRY_METADATA_LOOKUPS.with(|calls| calls.set(0));
        assert_eq!(
            local
                .metadata_no_follow(&vp("/link"))
                .expect("strict metadata")
                .file_type,
            FileType::Symlink { target: None },
        );
        assert_eq!(ENTRY_METADATA_LOOKUPS.with(std::cell::Cell::get), 0);
    }

    /// Exercise the provider only through the `VfsProvider` trait object —
    /// this is what engine/CLI code will actually call.
    fn as_trait(provider: &LocalProvider) -> &dyn VfsProvider {
        provider
    }

    /// Report that a test cannot verify anything in the current
    /// environment — and, in CI, make that a hard failure.
    ///
    /// Final-review finding 3: several tests below skip themselves (an
    /// `eprintln!` plus an early `return`) when a privilege or a tool they
    /// need is unavailable, which is the right call on a contributor's
    /// machine but means the test still reports `ok` having asserted
    /// nothing. That was previously policed from outside, by a CI step that
    /// grepped test output for a skip message — a guard that
    /// `cargo test <filter>` silently disarms, because it exits 0 when the
    /// filter matches nothing (`cargo test -p quickthorn-vfs --lib zzz` →
    /// `0 passed; 94 filtered out`, exit 0), so renaming a test or flipping
    /// its `#[cfg]` left the grep looking at an empty log and CI green.
    ///
    /// Making the TEST the guard removes that failure mode entirely: there
    /// is nothing to rename around. GitHub Actions (and essentially every
    /// other CI provider) sets `CI`, so a skip on a properly provisioned
    /// runner is a red build naming exactly what was missing, while a
    /// developer machine keeps the friendly skip.
    #[cfg(any(unix, windows))]
    fn skip_unless_ci(test_name: &str, reason: &str) {
        assert!(
            std::env::var_os("CI").is_none(),
            "{test_name} could not run its real assertions in CI: {reason}. \
             This test is the guard for that coverage, so a CI environment \
             that cannot satisfy its prerequisites is a build failure, not a \
             silent skip — fix the runner (or the test's prerequisites) \
             rather than ignoring this."
        );
        eprintln!("skipping {test_name}: {reason}");
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn path_mount_id_reports_a_value_on_glibc() {
        assert!(
            path_mount_id(Path::new("/")).is_some(),
            "glibc hosts with Linux 5.8+ should report STATX_MNT_ID for /"
        );
    }

    #[cfg(all(target_os = "linux", not(target_env = "gnu")))]
    #[test]
    fn path_mount_id_is_unavailable_on_musl() {
        assert_eq!(path_mount_id(Path::new("/")), None);
    }

    #[test]
    fn list_through_trait_object_yields_created_entries_with_name_type_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"hello").expect("write file");
        std::fs::create_dir(dir.path().join("sub")).expect("create subdir");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list root");

        let entries: Vec<DirEntry> = stream.map(|r| r.expect("entry ok")).collect();
        assert_eq!(entries.len(), 2);

        let file = entries
            .iter()
            .find(|e| e.name.display() == "a.txt")
            .expect("a.txt present");
        assert_eq!(file.metadata.file_type, FileType::File);
        assert_eq!(file.metadata.size, 5);

        let sub = entries
            .iter()
            .find(|e| e.name.display() == "sub")
            .expect("sub present");
        assert!(sub.metadata.is_dir());
    }

    /// Structural (not behavioral-on-filesystem) proof that
    /// `ListingStream::from_iter` — the combinator `LocalProvider::list`
    /// hands `read_dir` to — is lazy: the source iterator is not driven at
    /// all until the caller calls `.next()`/consumes the stream.
    #[test]
    fn listing_stream_from_iter_does_not_drive_source_until_consumed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_in_closure = Arc::clone(&calls);
        let source = (0..3).map(move |i| {
            calls_in_closure.fetch_add(1, Ordering::SeqCst);
            Ok(DirEntry {
                name: VfsName::from(format!("entry-{i}")),
                metadata: Metadata {
                    attributes: Default::default(),
                    object_identity: None,
                    file_type: FileType::File,
                    is_hidden: false,
                    size: 0,
                    mtime: None,
                    extras: None,
                },
            })
        });

        let stream = ListingStream::from_iter(source);
        // Constructing the stream must not have pulled any item yet.
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "from_iter must not eagerly drive its source"
        );

        let collected: Vec<_> = stream.collect();
        assert_eq!(collected.len(), 3);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "consuming the stream drives the source"
        );
    }

    /// Best-effort, real-filesystem companion to the test above: build the
    /// stream, create a new file, THEN consume — proving `LocalProvider::list`
    /// doesn't collect entries into a `Vec` up front (a collected `Vec`
    /// could never see the later-created file).
    ///
    /// Limitation: this leans on `read_dir`/`readdir(3)` not eagerly
    /// snapshotting the whole directory at open time. That's the observed
    /// behavior on common local filesystems (tmpfs/ext4) used here, not a
    /// POSIX guarantee — so this is a supporting structural signal, not a
    /// portability guarantee. The deterministic proof is the test above.
    #[test]
    fn list_reflects_entries_created_after_construction_before_iteration() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("first.txt"), b"a").expect("write first");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list root");

        // Created after the stream object exists, before any iteration.
        std::fs::write(dir.path().join("second.txt"), b"b").expect("write second");

        let names: BTreeSet<String> = stream
            .map(|r| r.expect("entry ok").name.display())
            .collect();
        assert!(names.contains("first.txt"));
        assert!(
            names.contains("second.txt"),
            "expected the late-created entry to be visible (best-effort, see doc comment)"
        );
    }

    #[test]
    fn metadata_on_file_reports_file_type_and_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("f.txt"), b"hello world").expect("write");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let meta = as_trait(&provider)
            .metadata(&vp("/f.txt"))
            .expect("metadata");

        assert_eq!(meta.file_type, FileType::File);
        assert_eq!(meta.size, 11);
    }

    #[test]
    fn metadata_on_dir_reports_dir_type() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let meta = as_trait(&provider).metadata(&vp("/sub")).expect("metadata");

        assert!(meta.is_dir());
    }

    #[test]
    fn metadata_not_found_yields_typed_not_found_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        match as_trait(&provider).metadata(&vp("/missing")) {
            Err(VfsError::NotFound { path }) => assert_eq!(path, "/missing"),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn dotdot_segment_is_rejected_without_escaping_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        // `VPath::parse` does not collapse dot segments, so this produces a
        // literal `[".."]` segment rather than a relative escape.
        let traversal = vp("/..");

        match as_trait(&provider).metadata(&traversal) {
            Err(VfsError::Other { .. }) => {}
            other => panic!("expected a rejected-traversal error, got {other:?}"),
        }
        match as_trait(&provider).list(&traversal, ListOptions::default()) {
            Err(VfsError::Other { .. }) => {}
            other => panic!("expected list() to reject '..' too, got {other:?}"),
        }
    }

    #[test]
    #[cfg(unix)]
    fn dotfile_is_reported_hidden() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join(".hidden"), b"x").expect("write");

        let provider = LocalProvider::new(dir.path().to_path_buf());

        let meta = as_trait(&provider)
            .metadata(&vp("/.hidden"))
            .expect("metadata");
        assert!(meta.is_hidden);

        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list");
        let entry = stream
            .map(|r| r.expect("entry"))
            .find(|e| e.name.display() == ".hidden")
            .expect(".hidden entry present");
        assert!(entry.metadata.is_hidden);
    }

    #[test]
    #[cfg(unix)]
    fn symlink_to_file_metadata_and_listing() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("target.txt"), b"hi").expect("write target");
        symlink(dir.path().join("target.txt"), dir.path().join("link")).expect("symlink");

        let provider = LocalProvider::new(dir.path().to_path_buf());

        let meta = as_trait(&provider)
            .metadata(&vp("/link"))
            .expect("metadata");
        match meta.file_type {
            FileType::Symlink {
                target: Some(TargetKind::File),
            } => {}
            other => panic!("expected Symlink{{target: Some(File)}}, got {other:?}"),
        }

        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list");
        let entry = stream
            .map(|r| r.expect("entry"))
            .find(|e| e.name.display() == "link")
            .expect("link entry present");
        match entry.metadata.file_type {
            FileType::Symlink {
                target: Some(TargetKind::File),
            } => {}
            other => panic!("expected Symlink{{target: Some(File)}} in listing, got {other:?}"),
        }
    }

    /// `read` checks the opened handle, which follows the link, so a
    /// symlink to a directory is refused at `read` — not by the first chunk
    /// read failing later, as when the check was a pre-open `lstat`.
    #[test]
    #[cfg(unix)]
    fn read_through_a_symlink_to_a_directory_is_refused_at_read() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("target_dir")).expect("mkdir");
        symlink(dir.path().join("target_dir"), dir.path().join("dirlink")).expect("symlink");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        match as_trait(&provider).read(&vp("/dirlink")) {
            Err(VfsError::IsADirectory { path }) => assert_eq!(path, "/dirlink"),
            Err(other) => panic!("expected IsADirectory, got {other:?}"),
            Ok(_) => panic!("expected IsADirectory, got a read handle"),
        }
    }

    #[test]
    #[cfg(unix)]
    fn symlink_to_dir_metadata() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("target_dir")).expect("mkdir");
        symlink(dir.path().join("target_dir"), dir.path().join("dirlink")).expect("symlink");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let meta = as_trait(&provider)
            .metadata(&vp("/dirlink"))
            .expect("metadata");

        match meta.file_type {
            FileType::Symlink {
                target: Some(TargetKind::Dir),
            } => {}
            other => panic!("expected Symlink{{target: Some(Dir)}}, got {other:?}"),
        }
    }

    #[test]
    #[cfg(unix)]
    fn broken_symlink_reports_no_target_kind() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        symlink(dir.path().join("does-not-exist"), dir.path().join("broken")).expect("symlink");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let meta = as_trait(&provider)
            .metadata(&vp("/broken"))
            .expect("metadata");

        match meta.file_type {
            FileType::Symlink { target: None } => {}
            other => panic!("expected Symlink{{target: None}}, got {other:?}"),
        }
    }

    /// Task 3.2: `symlink_to_dir_metadata` above only checks `metadata()`.
    /// `list()` goes through a separate code path (`dir_entry_from_fs` /
    /// `DirEntry::metadata`) — verify it independently classifies a
    /// symlink-to-dir entry the same way.
    #[test]
    #[cfg(unix)]
    fn symlink_to_dir_listed_via_list_yields_dir_target() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("target_dir")).expect("mkdir");
        symlink(dir.path().join("target_dir"), dir.path().join("dirlink")).expect("symlink");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list");
        let entry = stream
            .map(|r| r.expect("entry"))
            .find(|e| e.name.display() == "dirlink")
            .expect("dirlink entry present");

        match entry.metadata.file_type {
            FileType::Symlink {
                target: Some(TargetKind::Dir),
            } => {}
            other => panic!("expected Symlink{{target: Some(Dir)}} in listing, got {other:?}"),
        }
    }

    /// Task 3.2: same gap as above, for the broken-symlink case — `list()`
    /// must yield the entry (not abort enumeration) with no target kind.
    #[test]
    #[cfg(unix)]
    fn broken_symlink_listed_via_list_yields_no_target_kind() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        symlink(dir.path().join("does-not-exist"), dir.path().join("broken")).expect("symlink");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list");
        let entry = stream
            .map(|r| r.expect("entry"))
            .find(|e| e.name.display() == "broken")
            .expect("broken entry present");

        match entry.metadata.file_type {
            FileType::Symlink { target: None } => {}
            other => panic!("expected Symlink{{target: None}} in listing, got {other:?}"),
        }
    }

    /// Spec scenario: a directory containing a regular file AND a broken
    /// symlink must enumerate both, with `list()` never returning an `Err`
    /// (per-entry classification, not per-entry enumeration failure).
    #[test]
    #[cfg(unix)]
    fn dir_with_regular_file_and_broken_symlink_lists_both_without_error() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("regular.txt"), b"hi").expect("write");
        symlink(dir.path().join("does-not-exist"), dir.path().join("broken")).expect("symlink");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list");

        let entries: Vec<DirEntry> = stream
            .map(|r| r.expect("list() must not abort enumeration on a broken symlink"))
            .collect();
        assert_eq!(entries.len(), 2);

        let regular = entries
            .iter()
            .find(|e| e.name.display() == "regular.txt")
            .expect("regular.txt present");
        assert_eq!(regular.metadata.file_type, FileType::File);

        let broken = entries
            .iter()
            .find(|e| e.name.display() == "broken")
            .expect("broken present");
        assert!(matches!(
            broken.metadata.file_type,
            FileType::Symlink { target: None }
        ));
    }

    /// Symlink cycle (`a -> b -> a`): target-kind resolution must terminate
    /// (the underlying `fs::metadata` follow-stat hits `ELOOP`) rather than
    /// hang, and `list()` must still yield both entries.
    #[test]
    #[cfg(unix)]
    fn symlink_cycle_resolves_to_no_target_kind_without_hanging() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        symlink(dir.path().join("b"), dir.path().join("a")).expect("symlink a -> b");
        symlink(dir.path().join("a"), dir.path().join("b")).expect("symlink b -> a");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list");

        let entries: Vec<DirEntry> = stream
            .map(|r| r.expect("cyclic symlinks must not error enumeration"))
            .collect();
        assert_eq!(entries.len(), 2, "both cycle members must be listed");

        for entry in &entries {
            assert!(
                matches!(entry.metadata.file_type, FileType::Symlink { target: None }),
                "expected a cycle member to resolve to Symlink{{target: None}}, got {:?}",
                entry.metadata.file_type
            );
        }

        // Same via `metadata()` directly, for good measure.
        let meta = as_trait(&provider).metadata(&vp("/a")).expect("metadata");
        assert!(matches!(meta.file_type, FileType::Symlink { target: None }));
    }

    /// mtime for a symlink entry must come from `symlink_metadata` (the
    /// link's own timestamp), not a follow-stat of the target — and must be
    /// populated (and not error) even for a broken link, where following the
    /// target is impossible. Without adding a new dependency to control
    /// timestamps precisely, this asserts presence/no-error rather than a
    /// specific differing value (see brief 3.2).
    #[test]
    #[cfg(unix)]
    fn symlink_mtime_is_own_link_mtime_and_present_even_when_broken() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("target.txt"), b"hi").expect("write target");
        symlink(dir.path().join("target.txt"), dir.path().join("link")).expect("symlink");
        symlink(dir.path().join("does-not-exist"), dir.path().join("broken")).expect("symlink");

        let provider = LocalProvider::new(dir.path().to_path_buf());

        let link_meta = as_trait(&provider)
            .metadata(&vp("/link"))
            .expect("metadata on valid symlink must not error");
        assert!(
            link_meta.mtime.is_some(),
            "valid symlink must report an mtime (its own, via symlink_metadata)"
        );

        let broken_meta = as_trait(&provider)
            .metadata(&vp("/broken"))
            .expect("metadata on a broken symlink must not error");
        assert!(
            broken_meta.mtime.is_some(),
            "broken symlink must still report its own (link) mtime, no follow-stat needed"
        );
    }

    /// Windows counterpart of the symlink matrix above. Creating symlinks on
    /// Windows can require Developer Mode or `SeCreateSymbolicLinkPrivilege`;
    /// when the process lacks it, `symlink_file`/`symlink_dir` fail with
    /// `PermissionDenied`. Rather than fail an under-privileged
    /// contributor's build, this test detects that specific error and skips
    /// itself — but only OUTSIDE CI: in CI it fails loudly, because this
    /// test is itself the guard for real Windows symlink coverage (see
    /// [`skip_unless_ci`]). It is NOT `#[ignore]`d, so a GitHub-hosted
    /// `windows-latest` runner (which has the privilege) exercises it for
    /// real on every build.
    #[test]
    #[cfg(windows)]
    fn windows_symlink_matrix_via_list_and_metadata() {
        use std::os::windows::fs::{symlink_dir, symlink_file};

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("target.txt"), b"hi").expect("write target");
        std::fs::create_dir(dir.path().join("target_dir")).expect("mkdir");

        if let Err(err) = symlink_file(dir.path().join("target.txt"), dir.path().join("filelink")) {
            // ERROR_PRIVILEGE_NOT_HELD (1314) does not map to PermissionDenied.
            if err.kind() == io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(1314) {
                skip_unless_ci(
                    "windows_symlink_matrix_via_list_and_metadata",
                    &format!(
                        "symlink creation denied (Developer Mode / \
                         SeCreateSymbolicLinkPrivilege not available): {err}"
                    ),
                );
                return;
            }
            panic!("unexpected error creating file symlink: {err}");
        }
        symlink_dir(dir.path().join("target_dir"), dir.path().join("dirlink")).expect(
            "dir symlink creation, having just succeeded for a file symlink, should also succeed",
        );
        symlink_file(dir.path().join("does-not-exist"), dir.path().join("broken"))
            .expect("broken symlink creation, having just succeeded above, should also succeed");

        let provider = LocalProvider::new(dir.path().to_path_buf());

        let file_meta = as_trait(&provider)
            .metadata(&vp("/filelink"))
            .expect("metadata");
        assert!(matches!(
            file_meta.file_type,
            FileType::Symlink {
                target: Some(TargetKind::File)
            }
        ));

        let dir_meta = as_trait(&provider)
            .metadata(&vp("/dirlink"))
            .expect("metadata");
        assert!(matches!(
            dir_meta.file_type,
            FileType::Symlink {
                target: Some(TargetKind::Dir)
            }
        ));

        let broken_meta = as_trait(&provider)
            .metadata(&vp("/broken"))
            .expect("metadata");
        assert!(matches!(
            broken_meta.file_type,
            FileType::Symlink { target: None }
        ));

        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list");
        let entries: Vec<DirEntry> = stream.map(|r| r.expect("entry ok")).collect();
        let listed_filelink = entries
            .iter()
            .find(|e| e.name.display() == "filelink")
            .expect("filelink present in listing");
        assert!(matches!(
            listed_filelink.metadata.file_type,
            FileType::Symlink {
                target: Some(TargetKind::File)
            }
        ));
    }

    /// Task 3.3: `FILE_ATTRIBUTE_HIDDEN` mapping. `std` has no setter for the
    /// attribute, so this shells out to `attrib +h` (Windows-builtin); if
    /// `attrib` itself is unavailable in the environment, skip rather than
    /// fail — but only outside CI, where an unusable `attrib` means this
    /// test verified nothing and must say so (see [`skip_unless_ci`];
    /// final-review finding 3 noted this test previously had no guard at
    /// all). Also asserts the Unix dotfile rule does NOT apply on Windows:
    /// a `.dotfile` without the attribute is not hidden.
    #[test]
    #[cfg(windows)]
    fn windows_hidden_attribute_mapping_via_list_and_metadata() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hidden_path = dir.path().join("secret.txt");
        std::fs::write(&hidden_path, b"x").expect("write");
        let dotfile_path = dir.path().join(".dotfile");
        std::fs::write(&dotfile_path, b"x").expect("write");

        let attrib_result = std::process::Command::new("attrib")
            .arg("+h")
            .arg(&hidden_path)
            .status();
        let status = match attrib_result {
            Ok(status) => status,
            Err(err) => {
                skip_unless_ci(
                    "windows_hidden_attribute_mapping_via_list_and_metadata",
                    &format!("`attrib` unavailable: {err}"),
                );
                return;
            }
        };
        if !status.success() {
            skip_unless_ci(
                "windows_hidden_attribute_mapping_via_list_and_metadata",
                &format!("`attrib +h` did not succeed (status {status})"),
            );
            return;
        }

        let provider = LocalProvider::new(dir.path().to_path_buf());

        let hidden_meta = as_trait(&provider)
            .metadata(&vp("/secret.txt"))
            .expect("metadata");
        assert!(
            hidden_meta.is_hidden,
            "FILE_ATTRIBUTE_HIDDEN must map to is_hidden"
        );

        let dotfile_meta = as_trait(&provider)
            .metadata(&vp("/.dotfile"))
            .expect("metadata");
        assert!(
            !dotfile_meta.is_hidden,
            "dotfiles are NOT hidden on Windows — only the attribute counts"
        );

        let stream = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list");
        let entries: Vec<DirEntry> = stream.map(|r| r.expect("entry ok")).collect();
        let listed_hidden = entries
            .iter()
            .find(|e| e.name.display() == "secret.txt")
            .expect("secret.txt present in listing");
        assert!(listed_hidden.metadata.is_hidden);
        let listed_dotfile = entries
            .iter()
            .find(|e| e.name.display() == ".dotfile")
            .expect(".dotfile present in listing");
        assert!(!listed_dotfile.metadata.is_hidden);
    }

    /// Build a directory tree under `root` whose absolute path exceeds 260
    /// characters, returning the segments from `root` down to the deepest
    /// directory. `LocalProvider` has no `mkdir` capability (task 3.4 only
    /// covers `list`/`metadata`), so the tree is created directly via
    /// `std::fs`, not through the provider.
    ///
    /// Windows: a bare `std::fs::create_dir` enforces the legacy `MAX_PATH`
    /// (260-char) limit unless given an extended-length (`\\?\`-prefixed)
    /// absolute path, so each level is created through `resolve_fs_path` —
    /// the same helper `LocalProvider::resolve` uses — rather than a single
    /// `create_dir_all` call. Unix has no such limit for a path this length
    /// (well under the 4096-byte `PATH_MAX`), so one `create_dir_all` call
    /// suffices there.
    fn build_deep_tree(root: &Path) -> Vec<VfsName> {
        // 6 segments of 50 chars = 300 chars of segment content alone, plus
        // separators — comfortably past 260 once joined under any tempdir.
        let segment_name = "a".repeat(50);
        let segments: Vec<VfsName> = (0..6)
            .map(|_| VfsName::from(segment_name.clone()))
            .collect();

        #[cfg(windows)]
        {
            let mut cursor = root.to_path_buf();
            for segment in &segments {
                cursor.push(segment.as_os_str());
                let prefixed =
                    resolve_fs_path(cursor.clone()).expect("resolve_fs_path must not fail");
                fs::create_dir(&prefixed).expect("create_dir at extended-length path");
            }
        }
        #[cfg(not(windows))]
        {
            let mut cursor = root.to_path_buf();
            for segment in &segments {
                cursor.push(segment.as_os_str());
            }
            fs::create_dir_all(&cursor).expect("create_dir_all");
        }

        segments
    }

    /// Spec scenario "Deep tree listed on Windows" (Windows long paths):
    /// `list`/`metadata` must work through `LocalProvider` on a path whose
    /// absolute length exceeds 260 characters. Runs on every OS: Unix
    /// exercises a >260-char absolute path with no prefix logic involved (a
    /// no-op on that platform, see `build_deep_tree`'s doc comment); Windows
    /// exercises the extended-length `resolve_fs_path` machinery for real.
    #[cfg(windows)]
    #[test]
    fn resolve_fs_path_maps_unc_roots_to_verbatim_unc_prefix() {
        let mapped = resolve_fs_path(PathBuf::from(r"\\atheneum.local\MULTIMEDIA\Movies"))
            .expect("UNC path must map to verbatim UNC");
        assert_eq!(
            mapped,
            PathBuf::from(r"\\?\UNC\atheneum.local\MULTIMEDIA\Movies")
        );
        let already = resolve_fs_path(PathBuf::from(r"\\?\UNC\atheneum.local\MULTIMEDIA"))
            .expect("already verbatim UNC must stay unchanged");
        assert_eq!(already, PathBuf::from(r"\\?\UNC\atheneum.local\MULTIMEDIA"));
        let drive = resolve_fs_path(PathBuf::from(r"C:\Temp\demo"))
            .expect("drive path must keep verbatim disk prefix");
        assert_eq!(drive, PathBuf::from(r"\\?\C:\Temp\demo"));
    }

    #[test]
    fn deep_tree_exceeding_260_chars_lists_and_stats_through_local_provider() {
        let dir = tempfile::tempdir().expect("tempdir");
        let segments = build_deep_tree(dir.path());

        let absolute_len = dir.path().to_string_lossy().len()
            + segments
                .iter()
                .map(|s| s.display().len() + 1)
                .sum::<usize>();
        assert!(
            absolute_len > 260,
            "test setup must itself exceed 260 chars to exercise the long-path code path, got {absolute_len}"
        );

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let provider: &dyn VfsProvider = &provider;

        // metadata() on the deepest directory.
        let deep_path = VPath::from_segments(segments.clone());
        let meta = provider
            .metadata(&deep_path)
            .expect("metadata on a >260-char path must succeed");
        assert!(meta.is_dir());

        // list() on the deepest directory's parent must show the leaf.
        let parent_segments = segments[..segments.len() - 1].to_vec();
        let parent_path = VPath::from_segments(parent_segments);
        let stream = provider
            .list(&parent_path, ListOptions::default())
            .expect("list on a >260-char parent path must succeed");
        let entries: Vec<DirEntry> = stream.map(|r| r.expect("entry ok")).collect();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].metadata.is_dir());
        assert_eq!(
            entries[0].name,
            *segments.last().expect("segments is non-empty")
        );
    }

    // -- Task 7.3: parallel per-entry `stat` -----------------------------

    /// Poll `predicate` until true or `timeout` elapses. A bounded
    /// deadline, never a bare sleep: a pool that fails to shut down fails
    /// the assertion instead of hanging the suite.
    fn wait_for(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if predicate() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    const POOL_DEADLINE: Duration = Duration::from_secs(10);

    /// Fan-out must be invisible: over a tree large enough to span many
    /// chunks and every worker, `list()` yields exactly the directory's
    /// entries, byte-exactly, in `read_dir` order.
    ///
    /// The order control is a second, independent `fs::read_dir` pass over
    /// the same unmodified directory — which is precisely the guarantee
    /// "yields entries in `read_dir` order" makes, and what the pre-7.3
    /// serial adapter delivered by construction.
    #[test]
    fn list_over_a_multi_chunk_tree_yields_read_dir_order_and_the_exact_name_set() {
        const ENTRIES: usize = 2_000;

        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..ENTRIES {
            std::fs::write(dir.path().join(format!("e{i:05}.dat")), b"").expect("write");
        }

        let control: Vec<VfsName> = fs::read_dir(dir.path())
            .expect("control read_dir")
            .map(|e| VfsName::from(e.expect("control entry").file_name()))
            .collect();
        assert_eq!(control.len(), ENTRIES);

        let provider = LocalProvider::new(dir.path().to_path_buf()).with_stat_workers(8);
        let listed: Vec<VfsName> = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list root")
            .map(|r| r.expect("entry ok").name)
            .collect();

        assert_eq!(
            listed, control,
            "parallel stat must not perturb read_dir order"
        );

        // Set-exactness, asserted independently of order so a future
        // provider that legitimately reorders still has its correctness
        // pinned.
        let listed_set: BTreeSet<&VfsName> = listed.iter().collect();
        let expected_set: BTreeSet<&VfsName> = control.iter().collect();
        assert_eq!(listed_set, expected_set);
        assert_eq!(listed_set.len(), ENTRIES, "no duplicates, no omissions");
    }

    /// The names are read in one go and looked up one by one, so an entry can
    /// be deleted in between. That entry is simply gone: reporting an error
    /// made the folder tree show a busy folder such as `/tmp` as unreadable.
    #[cfg(unix)]
    #[test]
    fn an_entry_deleted_during_the_listing_is_left_out_without_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..20 {
            std::fs::create_dir(dir.path().join(format!("d{i}"))).expect("mkdir");
        }
        let provider = LocalProvider::new(dir.path().to_path_buf());
        // No workers: each entry is looked up only when it is pulled.
        let options = ListOptions {
            max_workers: Some(0),
            ..ListOptions::default()
        };
        let mut stream = as_trait(&provider)
            .list(&vp("/"), options)
            .expect("list root");
        let first = stream.next().expect("an entry").expect("entry ok");
        for i in 0..20 {
            std::fs::remove_dir(dir.path().join(format!("d{i}"))).expect("rmdir");
        }

        let rest: Vec<_> = stream.collect();
        assert!(first.name.display().starts_with('d'));
        assert!(
            rest.is_empty(),
            "deleted entries must be left out: {rest:?}"
        );
    }

    /// A serial pool (`with_stat_workers(1)`) and a fanned-out one must be
    /// observationally identical, entry for entry — metadata included, not
    /// just names.
    #[test]
    fn serial_and_parallel_pools_produce_identical_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..300 {
            std::fs::write(dir.path().join(format!("f{i:03}.txt")), vec![b'x'; i])
                .expect("write file");
        }
        std::fs::create_dir(dir.path().join("subdir")).expect("mkdir");

        let collect_with = |workers: usize| -> Vec<DirEntry> {
            let provider = LocalProvider::new(dir.path().to_path_buf()).with_stat_workers(workers);
            as_trait(&provider)
                .list(&vp("/"), ListOptions::default())
                .expect("list root")
                .map(|r| r.expect("entry ok"))
                .collect()
        };

        assert_eq!(collect_with(1), collect_with(8));
    }

    /// Laziness, structurally: `list()` may open the directory (so a bad
    /// path still errors synchronously) but must not spawn a thread until
    /// the caller pulls, and must be back to nothing once the stream is
    /// gone.
    ///
    /// Only the *before* side is asserted on the count here. The converse —
    /// pulling really does start the pool — is pinned deterministically by
    /// `dropping_a_listing_stream_mid_enumeration_tears_down_the_stat_pool`
    /// below and by `list_pool::tests::dropping_mid_stream_terminates_every_worker_and_the_producer`,
    /// both of which use a source far larger than the pool's in-flight
    /// bound so the producer provably cannot have finished. Asserting it on
    /// a small directory would be a race: the pool can legitimately have
    /// completed and shut down again before the assertion runs.
    #[test]
    fn list_spawns_no_pool_threads_until_the_stream_is_pulled() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..500 {
            std::fs::write(dir.path().join(format!("f{i:03}")), b"").expect("write");
        }

        let provider = LocalProvider::new(dir.path().to_path_buf()).with_stat_workers(8);
        let liveness = Arc::new(());
        let mut stream = provider
            .list_with_liveness(&vp("/"), &ListOptions::default(), Arc::clone(&liveness))
            .expect("list root");

        // 2 = this test's clone + the not-yet-started stream's own. Any
        // spawned thread would push it higher.
        assert_eq!(
            Arc::strong_count(&liveness),
            2,
            "constructing the stream must not spawn any pool thread"
        );

        assert!(stream.next().is_some(), "stream must yield entries");

        drop(stream);
        assert!(wait_for(
            || Arc::strong_count(&liveness) == 1,
            POOL_DEADLINE
        ));
    }

    /// `max_workers: Some(0)` — a caller already listing side by side, such
    /// as a parallel find — maps a multi-chunk directory on the calling
    /// thread: the liveness token is never handed to a thread.
    #[test]
    fn a_listing_with_no_workers_left_starts_no_thread() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..1600 {
            std::fs::write(dir.path().join(format!("f{i:04}")), b"").expect("write");
        }
        let provider = LocalProvider::new(dir.path().to_path_buf()).with_stat_workers(8);
        let liveness = Arc::new(());
        let opts = ListOptions {
            max_workers: Some(0),
            ..ListOptions::default()
        };
        let stream = provider
            .list_with_liveness(&vp("/"), &opts, Arc::clone(&liveness))
            .expect("list root");
        // Windows' chunk filler keeps the token in the stream itself.
        let held = if cfg!(windows) { 2 } else { 1 };
        let mut listed = 0;
        for item in stream {
            item.expect("entry");
            listed += 1;
            assert_eq!(Arc::strong_count(&liveness), held, "no thread may hold it");
        }
        assert_eq!(listed, 1600);
    }

    /// `max_workers: Some(n)` caps the stat pool: across a four-chunk
    /// directory that an 8-worker pool would give four workers, at most the
    /// producer and two workers ever hold the liveness token.
    #[test]
    fn a_listing_worker_cap_bounds_the_stat_pool() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..1600 {
            std::fs::write(dir.path().join(format!("f{i:04}")), b"").expect("write");
        }
        let provider = LocalProvider::new(dir.path().to_path_buf()).with_stat_workers(8);
        let liveness = Arc::new(());
        let opts = ListOptions {
            max_workers: Some(2),
            ..ListOptions::default()
        };
        let mut peak = 0;
        let mut listed = 0;
        for item in provider
            .list_with_liveness(&vp("/"), &opts, Arc::clone(&liveness))
            .expect("list root")
        {
            item.expect("entry");
            listed += 1;
            peak = peak.max(Arc::strong_count(&liveness));
        }
        assert_eq!(listed, 1600);
        // This test's clone + the producer + two workers.
        assert!(peak <= 4, "the cap was exceeded: {peak} live tokens");
    }

    /// Cancellation over a real, large tree: dropping the stream partway
    /// through must return immediately AND leave nothing running. Proven by
    /// the liveness token (see [`LocalProvider::list_with_liveness`]) rather
    /// than by a platform thread API, and bounded by a deadline so a
    /// regression fails loudly instead of hanging CI.
    ///
    /// The fixture is sized against the pool's in-flight bound on purpose:
    /// 4 workers can hold at most a few thousand entries across their
    /// channels, so with 20k entries the producer provably has not finished
    /// after 64 pulls — "the pool must be live mid-enumeration" is a fact
    /// here, not a hopeful race.
    #[test]
    fn dropping_a_listing_stream_mid_enumeration_tears_down_the_stat_pool() {
        const ENTRIES: usize = 20_000;

        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..ENTRIES {
            std::fs::write(dir.path().join(format!("e{i:05}.dat")), b"").expect("write");
        }

        let provider = LocalProvider::new(dir.path().to_path_buf()).with_stat_workers(4);
        let liveness = Arc::new(());
        let mut stream = provider
            .list_with_liveness(&vp("/"), &ListOptions::default(), Arc::clone(&liveness))
            .expect("list root");

        let mut pulled = 0;
        for _ in 0..64 {
            assert!(stream.next().is_some(), "stream must yield entries");
            pulled += 1;
        }
        assert_eq!(pulled, 64);
        assert!(
            Arc::strong_count(&liveness) > 1,
            "the pool must be live mid-enumeration"
        );

        let dropped_at = Instant::now();
        drop(stream);
        let drop_elapsed = dropped_at.elapsed();
        assert!(
            drop_elapsed < Duration::from_secs(1),
            "dropping a listing stream must not block on the pool, took {drop_elapsed:?}"
        );

        assert!(
            wait_for(|| Arc::strong_count(&liveness) == 1, POOL_DEADLINE),
            "stat-pool threads leaked after cancellation: {} still alive",
            Arc::strong_count(&liveness).saturating_sub(1)
        );
    }

    /// Per-entry `stat` failures must be yielded as `Err` items in place —
    /// enumeration continues, nothing is dropped, and the stream is not
    /// aborted.
    ///
    /// A directory that is readable but not searchable (`r--`) is the one
    /// portable-on-Unix way to make `stat` fail for entries `read_dir`
    /// still reports: `getdents` needs only read permission, `fstatat`
    /// needs the execute (search) bit. Because the bit is a property of the
    /// *directory*, every entry in it fails — the mixed healthy/failing
    /// case is covered deterministically (and portably) at the pool level
    /// by `list_pool::tests::parallel_map_yields_per_item_errors_inline_without_aborting`,
    /// which drives the identical merge machinery.
    ///
    /// Skipped when running as root, which ignores permission bits entirely
    /// — but only outside CI (see [`skip_unless_ci`]): the moment CI moves
    /// to a container (where root is the default user) that skip would
    /// silently delete this coverage, so in CI it is a failure instead.
    #[test]
    #[cfg(unix)]
    fn entries_whose_stat_fails_are_yielded_as_errors_without_aborting_enumeration() {
        use std::os::unix::fs::PermissionsExt;

        const ENTRIES: usize = 200;

        let parent = tempfile::tempdir().expect("tempdir");
        let locked = parent.path().join("locked");
        std::fs::create_dir(&locked).expect("mkdir");
        for i in 0..ENTRIES {
            std::fs::write(locked.join(format!("f{i:03}")), b"").expect("write");
        }

        // Readable, not searchable.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o400))
            .expect("chmod 0400");

        let provider = LocalProvider::new(locked.clone()).with_stat_workers(4);
        let items: Vec<Result<DirEntry>> = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list must still open the readable directory")
            .collect();

        // Restore before the assertions so a failure still leaves a
        // removable tree behind for `TempDir`'s cleanup.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700))
            .expect("restore mode");

        if items.iter().all(|item| item.is_ok()) {
            skip_unless_ci(
                "entries_whose_stat_fails_are_yielded_as_errors_without_aborting_enumeration",
                "this process can stat inside a non-searchable directory (running as \
                 root?), so there is no way to make a per-entry `stat` fail here",
            );
            return;
        }

        assert_eq!(
            items.len(),
            ENTRIES,
            "a failing entry must be yielded, not skipped, and must not truncate the stream"
        );
        assert!(
            items
                .iter()
                .all(|item| matches!(item, Err(VfsError::Io { .. }))),
            "every unstat-able entry must surface as a typed Io error"
        );
    }

    #[test]
    fn capabilities_declare_list_metadata_and_watch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let caps = as_trait(&provider).capabilities();

        assert!(caps.list);
        assert!(caps.metadata);
        // Task 3.5: a real `notify`-backed watcher now backs this.
        assert!(caps.watch);
        // Task group 6: the write side is implemented against a real
        // filesystem. Each flag being `true` is an obligation, discharged by
        // `tests/conformance_local.rs` running the shared suite — this
        // assertion only pins that we still *claim* them, so that turning one
        // off silently is a test failure rather than a quiet capability
        // regression.
        assert!(caps.read);
        assert!(caps.write);
        assert!(caps.mkdir);
        assert!(caps.delete);
        assert!(caps.rename);
        assert!(caps.atomic_publish);
        assert!(
            caps.fast_copy,
            "LocalProvider must advertise fast_copy once the platform hook lands (f75 2.1)"
        );
    }

    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// `is_hidden -> true` survived, because the only hidden-flag test
    /// asserted that a DOTFILE is hidden and nothing asserted that an
    /// ordinary file is not. A predicate is only pinned by both answers.
    #[test]
    #[cfg(unix)]
    fn ordinary_file_is_not_reported_hidden() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("visible.txt"), b"x").expect("write");
        std::fs::write(dir.path().join(".hidden"), b"x").expect("write");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        let entries: Vec<DirEntry> = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list")
            .map(|entry| entry.expect("entry"))
            .collect();

        let visible = entries
            .iter()
            .find(|entry| entry.name.display() == "visible.txt")
            .expect("visible.txt must be listed");
        let hidden = entries
            .iter()
            .find(|entry| entry.name.display() == ".hidden")
            .expect(".hidden must be listed");

        assert!(
            !visible.metadata.is_hidden,
            "a name with no leading dot must not be hidden"
        );
        assert!(hidden.metadata.is_hidden, "a dotfile must be hidden");

        // The same predicate through the other call site.
        assert!(
            !as_trait(&provider)
                .metadata(&vp("/visible.txt"))
                .expect("metadata")
                .is_hidden
        );
        assert!(
            as_trait(&provider)
                .metadata(&vp("/.hidden"))
                .expect("metadata")
                .is_hidden
        );
    }

    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// `mtime_secs -> Some(0)` / `Some(1)` / `Some(-1)` all survived — every
    /// existing test asserted only that an mtime was `Some`, never that it
    /// was the file's REAL modification time. Pinned here against wall clock
    /// with a generous window (the value must track "now", not a constant).
    #[test]
    fn mtime_is_the_files_real_modification_time_not_a_constant() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("fresh.txt"), b"x").expect("write");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock must be after the unix epoch")
            .as_secs() as i64;

        let listed = as_trait(&provider)
            .list(&vp("/"), ListOptions::default())
            .expect("list")
            .map(|entry| entry.expect("entry"))
            .find(|entry| entry.name.display() == "fresh.txt")
            .expect("fresh.txt must be listed");
        let stated = as_trait(&provider)
            .metadata(&vp("/fresh.txt"))
            .expect("metadata");

        for (source, mtime) in [("list", listed.metadata.mtime), ("metadata", stated.mtime)] {
            let mtime = mtime.unwrap_or_else(|| panic!("{source} must report an mtime"));
            // A just-created file's mtime is "about now": anything more than
            // a day out means a constant, not a real timestamp.
            assert!(
                (mtime - now).abs() < 86_400,
                "{source} reported mtime {mtime}, which is not near the current \
                 epoch second {now} — it looks like a constant, not the file's \
                 real modification time"
            );
        }
    }
}

/// Real-filesystem, timeout-bounded tests for `LocalProvider::watch`.
///
/// Module named `watch_tests` (not folded into `mod tests` above) so the
/// tier-1 filter `cargo test -p quickthorn-vfs local::watch` selects exactly this
/// module.
#[cfg(test)]
mod watch_tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use crate::provider::TryRecvResult;

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn as_trait(provider: &LocalProvider) -> &dyn VfsProvider {
        provider
    }

    /// Poll `stream` with `try_recv` (never blocks) until `pred` matches an
    /// event, the stream terminates, or `timeout` elapses — never a single
    /// fixed sleep-and-hope, always a bounded, checkable deadline so a
    /// genuine bug fails fast instead of hanging the suite.
    fn recv_until(
        stream: &WatchStream,
        timeout: Duration,
        mut pred: impl FnMut(&WatchEvent) -> bool,
    ) -> Option<WatchEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            match stream.try_recv() {
                TryRecvResult::Event(Ok(event)) => {
                    if pred(&event) {
                        return Some(event);
                    }
                }
                TryRecvResult::Event(Err(_)) => {}
                TryRecvResult::Terminated => return None,
                TryRecvResult::Empty => {}
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Spec scenario "Create event observed": creating a file inside the
    /// watched directory after `watch()` starts must be observed as
    /// `Created` for that file's `VPath` — or, since backend coalescing is
    /// inherently timing-dependent, `Rescan` is also an acceptable, spec-
    /// sanctioned outcome ("Created (or Rescan)").
    #[test]
    fn watch_observes_create_event_for_new_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let stream = as_trait(&provider).watch(&vp("/")).expect("watch");

        std::fs::write(dir.path().join("created.txt"), b"hi").expect("write");

        let event = recv_until(&stream, Duration::from_secs(5), |event| {
            matches!(event.kind, WatchEventKind::Created | WatchEventKind::Rescan)
        })
        .expect("expected a Created (or Rescan) event within 5s");

        if matches!(event.kind, WatchEventKind::Created) {
            assert_eq!(event.path, vp("/created.txt"));
        }
    }

    /// F52: a volume without change notices is looked at regularly, and each
    /// change names its entry instead of asking for a whole new listing.
    #[cfg(not(windows))]
    #[test]
    fn looking_regularly_reports_each_changed_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonical");
        std::os::unix::fs::symlink("missing", root.join("broken")).expect("symlink");
        let (stream, sender, _guard) = WatchStream::channel();
        let watched = root.clone();
        let mut watcher = new_dir_watcher(&root, true, move |event| {
            handle_notify_event(&sender, &vp("/"), &watched, event);
        })
        .expect("watcher");
        watcher
            .watch(&root, RecursiveMode::NonRecursive)
            .expect("watch");

        let file = root.join("file");
        let next = || recv_until(&stream, Duration::from_secs(8), |_| true).expect("an event");
        fs::write(&file, "one").expect("write");
        assert_eq!(next().kind, WatchEventKind::Created);
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        let open = fs::File::options().write(true).open(&file).expect("open");
        open.set_modified(later).expect("date");
        drop(open);
        let changed = next();
        assert_eq!(changed.kind, WatchEventKind::Modified);
        assert_eq!(changed.path, vp("/file"));
        fs::remove_file(&file).expect("remove");
        assert_eq!(next().kind, WatchEventKind::Deleted);
    }

    /// Spec scenario "Watch cancellation releases resources": dropping the
    /// returned stream (which carries the `notify` watcher's guard, see
    /// `WatchStream::with_guard`) must actually RELEASE the watcher, and
    /// must do so promptly.
    ///
    /// Final-review finding 2: the previous version of this test bounded
    /// `drop(stream)` in a 5 s timeout and asserted nothing else, so
    /// replacing the cleanup with `std::mem::forget(watcher)` — an inotify
    /// fd leaked on *every* `watch()` call, i.e. once per pane navigation in
    /// a real file manager — left the whole `quickthorn-vfs` suite green. Release
    /// is now observable: [`LocalProvider::live_watchers`] is bumped when a
    /// watcher is armed and decremented by that watcher's own `Drop` (see
    /// [`WatcherHandle`]), so this test can watch it fall back to zero.
    ///
    /// Deliberately NOT an fd count from `/proc/self/fd`: that is a
    /// process-global number, and `cargo test` runs this file's tests
    /// concurrently with every other test in the crate (several of which
    /// open thousands of files), so it could only ever be a flaky check
    /// here. The counter is per-provider and therefore exact.
    ///
    /// Termination of the stream on guard drop is pinned separately, and
    /// deterministically, by
    /// `provider::watch_tests::guard_drop_terminates_stream`.
    #[test]
    fn dropping_watch_stream_releases_the_watcher_without_hanging() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        assert_eq!(
            provider.live_watcher_count(),
            0,
            "a fresh provider must own no watchers"
        );

        let stream = as_trait(&provider).watch(&vp("/")).expect("watch");
        assert_eq!(
            provider.live_watcher_count(),
            1,
            "watch() must arm exactly one watcher"
        );

        // Anti-vacuous: prove the watcher is genuinely armed and emitting
        // before asserting anything about its teardown, so "released" can
        // never be trivially satisfied by "was never really live".
        std::fs::write(dir.path().join("armed.txt"), b"hi").expect("write");
        recv_until(&stream, Duration::from_secs(5), |event| {
            matches!(event.kind, WatchEventKind::Created | WatchEventKind::Rescan)
        })
        .expect("the watcher must be live (a Created/Rescan event within 5s) before it is dropped");

        let (done_tx, done_rx) = mpsc::channel();
        let joiner = thread::spawn(move || {
            drop(stream);
            let _ = done_tx.send(());
        });

        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("dropping the watch stream must not hang");
        joiner.join().expect("drop must not panic");

        // Bounded deadline rather than an immediate assert: `drop` runs the
        // cleanup synchronously today, but a backend that hands teardown to
        // its own thread would still be correct — leaking it would not.
        let deadline = Instant::now() + Duration::from_secs(5);
        while provider.live_watcher_count() != 0 {
            assert!(
                Instant::now() < deadline,
                "dropping the watch stream leaked the notify watcher: {} still alive",
                provider.live_watcher_count()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Unit tests for the raw-`notify`-event → [`WatchEvent`] translation
/// ([`handle_notify_event`] / [`child_vpath`]).
///
/// Mutation-testing finding (docs/mutation-testing.md, task 8.4): the whole
/// suite passed with EVERY non-`Create` match arm of `handle_notify_event`
/// deleted, and with `child_vpath` replaced by `None`. The real-filesystem
/// `watch_tests` above could not see that, because they accept `Rescan` as a
/// valid outcome for any scenario (backend coalescing is timing-dependent,
/// so they must) — which is exactly what a deleted arm degrades to. The
/// mapping table is therefore pinned here instead, where it is a pure
/// function of its input and nothing is timing-dependent.
#[cfg(test)]
mod notify_mapping_tests {
    use super::*;

    use notify::event::{AccessKind, CreateKind, DataChange, MetadataKind, RemoveKind};

    use crate::provider::TryRecvResult;

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn watched_dir() -> PathBuf {
        PathBuf::from("/watched/dir")
    }

    fn raw(kind: EventKind, paths: &[PathBuf]) -> notify::Result<notify::Event> {
        let mut event = notify::Event::new(kind);
        for path in paths {
            event = event.add_path(path.clone());
        }
        Ok(event)
    }

    /// Feed one raw notify result through [`handle_notify_event`] and collect
    /// every [`WatchEvent`] it emitted, in order.
    fn mapped(base: &VPath, result: notify::Result<notify::Event>) -> Vec<WatchEvent> {
        let dir = watched_dir();
        let (stream, sender, guard) = WatchStream::channel();
        handle_notify_event(&sender, base, &dir, result);
        drop(sender);
        drop(guard);

        let mut emitted = Vec::new();
        loop {
            match stream.try_recv() {
                TryRecvResult::Event(Ok(event)) => emitted.push(event),
                TryRecvResult::Event(Err(err)) => panic!("unexpected error event: {err:?}"),
                TryRecvResult::Terminated | TryRecvResult::Empty => return emitted,
            }
        }
    }

    fn rescan_of(base: &VPath) -> Vec<WatchEvent> {
        vec![WatchEvent {
            path: base.clone(),
            kind: WatchEventKind::Rescan,
        }]
    }

    /// UX audit 2026-11-17 (T1): a Quickthorn copy into a watched folder wrote
    /// staging files beside the destination; their events reached the
    /// listing, whose re-stat answered `NotFound` for the hidden name and
    /// escalated to a full rescan about once a second.
    #[test]
    fn staging_names_are_never_reported_and_their_rename_reports_the_final_name() {
        let base = vp("/base");
        let staging = watched_dir().join(format!("{}1234.5", crate::local_write::STAGING_PREFIX));
        let finished = watched_dir().join("report.txt");

        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            EventKind::Modify(ModifyKind::Any),
            EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            EventKind::Remove(RemoveKind::File),
        ] {
            assert_eq!(
                mapped(&base, raw(kind, std::slice::from_ref(&staging))),
                Vec::new(),
                "{kind:?} on a staging name"
            );
        }

        assert_eq!(
            mapped(
                &base,
                raw(
                    EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                    &[staging, finished],
                ),
            ),
            vec![WatchEvent {
                path: vp("/base/report.txt"),
                kind: WatchEventKind::Created,
            }]
        );
    }

    #[test]
    fn each_confident_notify_kind_maps_to_its_documented_watch_event_kind() {
        let base = vp("/base");
        let child = watched_dir().join("child.txt");

        let cases: [(&str, EventKind, WatchEventKind); 7] = [
            (
                "create",
                EventKind::Create(CreateKind::File),
                WatchEventKind::Created,
            ),
            (
                "remove",
                EventKind::Remove(RemoveKind::File),
                WatchEventKind::Deleted,
            ),
            (
                "modify-data",
                EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                WatchEventKind::Modified,
            ),
            (
                "modify-metadata",
                EventKind::Modify(ModifyKind::Metadata(MetadataKind::WriteTime)),
                WatchEventKind::Modified,
            ),
            (
                "modify-any",
                EventKind::Modify(ModifyKind::Any),
                WatchEventKind::Modified,
            ),
            (
                "rename-from",
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                WatchEventKind::Deleted,
            ),
            (
                "rename-to",
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
                WatchEventKind::Created,
            ),
        ];

        for (label, kind, expected) in cases {
            let emitted = mapped(&base, raw(kind, std::slice::from_ref(&child)));
            assert_eq!(
                emitted,
                vec![WatchEvent {
                    path: vp("/base/child.txt"),
                    kind: expected,
                }],
                "{label}: wrong translation"
            );
        }
    }

    #[test]
    fn every_path_of_a_multi_path_event_is_emitted_separately() {
        let base = vp("/base");
        let dir = watched_dir();
        let emitted = mapped(
            &base,
            raw(
                EventKind::Remove(RemoveKind::File),
                &[dir.join("a.txt"), dir.join("b.txt")],
            ),
        );

        assert_eq!(
            emitted,
            vec![
                WatchEvent {
                    path: vp("/base/a.txt"),
                    kind: WatchEventKind::Deleted,
                },
                WatchEvent {
                    path: vp("/base/b.txt"),
                    kind: WatchEventKind::Deleted,
                },
            ]
        );
    }

    #[test]
    fn ambiguous_kinds_and_backend_errors_escalate_to_rescan() {
        let base = vp("/base");
        let child = watched_dir().join("child.txt");

        let ambiguous = [
            EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
            EventKind::Modify(ModifyKind::Name(RenameMode::Other)),
            EventKind::Modify(ModifyKind::Other),
            EventKind::Any,
            EventKind::Other,
        ];
        for kind in ambiguous {
            assert_eq!(
                mapped(&base, raw(kind, std::slice::from_ref(&child))),
                rescan_of(&base),
                "{kind:?} must escalate to Rescan, never be guessed at or dropped"
            );
        }

        assert_eq!(
            mapped(&base, Err(notify::Error::generic("backend lost the watch"))),
            rescan_of(&base),
            "a backend error must escalate to Rescan"
        );
    }

    /// `RenameMode::Both` is the one rename shape that carries both halves at
    /// once, and `notify` documents the order: "The paths should be provided
    /// in this exact order (from, to)" (`notify-types` 2.1's `RenameMode`).
    /// So it maps to exactly the `Deleted`/`Created` pair `From` and `To`
    /// already produce separately — never to a `Rescan`, which supersedes
    /// every other event in its debounce batch and takes the enumeration
    /// epoch (and with it the cursor and the marks) down with it.
    ///
    /// The two paths are deliberately NOT in view order (`z` renamed to `a`),
    /// so a mapping that read them the other way round would report the
    /// creation of a file that just left.
    #[test]
    fn a_paired_rename_maps_to_the_delete_create_pair_its_own_halves_do() {
        let base = vp("/base");
        let dir = watched_dir();

        assert_eq!(
            mapped(
                &base,
                raw(
                    EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                    &[dir.join("z-old.txt"), dir.join("a-new.txt")],
                ),
            ),
            vec![
                WatchEvent {
                    path: vp("/base/z-old.txt"),
                    kind: WatchEventKind::Deleted,
                },
                WatchEvent {
                    path: vp("/base/a-new.txt"),
                    kind: WatchEventKind::Created,
                },
            ],
            "the first path is the one that went away, the second the one that arrived"
        );
    }

    /// …but only when there really are two paths to attribute. A `Both` with
    /// any other path count is a backend saying something this mapping cannot
    /// read, and guessing which half is which would be worse than re-listing.
    #[test]
    fn a_paired_rename_without_exactly_two_paths_still_escalates_to_rescan() {
        let base = vp("/base");
        let dir = watched_dir();
        let both = EventKind::Modify(ModifyKind::Name(RenameMode::Both));

        for paths in [
            Vec::new(),
            vec![dir.join("only.txt")],
            vec![dir.join("a.txt"), dir.join("b.txt"), dir.join("c.txt")],
        ] {
            assert_eq!(
                mapped(&base, raw(both, &paths)),
                rescan_of(&base),
                "a paired rename carrying {} paths cannot be split",
                paths.len()
            );
        }
    }

    #[test]
    fn paths_that_cannot_be_attributed_to_the_watched_dir_escalate_to_rescan() {
        let base = vp("/base");
        let dir = watched_dir();
        let create = EventKind::Create(CreateKind::File);

        // No paths at all.
        assert_eq!(mapped(&base, raw(create, &[])), rescan_of(&base));
        // Somewhere else entirely.
        assert_eq!(
            mapped(&base, raw(create, &[PathBuf::from("/elsewhere/x.txt")])),
            rescan_of(&base)
        );
        // A grandchild: the watch is non-recursive, so this is not ours.
        assert_eq!(
            mapped(&base, raw(create, &[dir.join("sub").join("x.txt")])),
            rescan_of(&base)
        );
    }

    #[test]
    fn access_events_are_ignored_rather_than_reported_or_escalated() {
        let base = vp("/base");
        let child = watched_dir().join("child.txt");

        assert!(
            mapped(&base, raw(EventKind::Access(AccessKind::Read), &[child])).is_empty(),
            "reads are not a content/structure change this API promises to report"
        );
    }

    #[test]
    fn child_vpath_accepts_only_immediate_children_of_the_watched_dir() {
        let dir = watched_dir();
        let base = vp("/base");

        assert_eq!(
            child_vpath(&dir, &base, &dir.join("a.txt")),
            Some(vp("/base/a.txt"))
        );
        assert_eq!(
            child_vpath(&dir, &base, &dir.join("sub").join("a.txt")),
            None
        );
        assert_eq!(
            child_vpath(&dir, &base, Path::new("/elsewhere/a.txt")),
            None
        );
        // No file name at all.
        assert_eq!(child_vpath(&dir, &base, Path::new("/")), None);
    }
}

#[cfg(all(test, windows))]
mod windows_bulk_listing_tests {
    use super::*;
    use std::cell::Cell;
    use std::os::windows::fs::{symlink_dir, symlink_file};
    use std::process::Command;

    thread_local! {
        // Set only on the inline parity test's thread to use 4 KiB batches.
        pub(super) static SMALL_BUFFER_QUERIES: Cell<Option<usize>> = const { Cell::new(None) };
    }

    #[test]
    fn bulk_listing_attribute_lookups_are_zero() {
        let temp = tempfile::tempdir().unwrap();
        let lookups_before = ENTRY_METADATA_LOOKUPS.get();
        // These names never exist on disk. A second lookup cannot supply the flags.
        let cases = [("readonly", 0x1, true, false), ("system", 0x4, false, true)];
        for (name, flags, readonly, system) in cases {
            let item = WindowsEntry::Bulk(RawDirEntry {
                name: Arc::from(OsStr::new(name)),
                attributes: flags,
                reparse_tag: 0,
                size: 0,
                last_write: 0,
            });
            let attributes = windows_listing_entry(temp.path(), Ok(item))
                .unwrap()
                .metadata
                .attributes;
            assert_eq!(attributes.readonly, Some(readonly));
            assert_eq!(attributes.system, Some(system));
            assert_eq!(attributes.executable, None);
        }
        assert_eq!(ENTRY_METADATA_LOOKUPS.get(), lookups_before);
    }

    #[test]
    fn windows_bulk_and_read_dir_fallback_report_the_same_attributes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cases = [
            ("readonly", "+r", true, false),
            ("system", "+s", false, true),
        ];
        for (name, flag, _, _) in cases {
            let path = root.join(name);
            fs::write(&path, b"").unwrap();
            assert!(Command::new("attrib")
                .arg(flag)
                .arg(path)
                .status()
                .unwrap()
                .success());
        }

        let provider = LocalProvider::new(root.to_owned());
        let options = ListOptions {
            max_workers: Some(0),
            ..ListOptions::default()
        };
        let mut bulk = provider.list(&VPath::root(), options).unwrap();
        let mut refused = Some(Err(io::Error::from_raw_os_error(50)));
        let mut fallback = windows_listing_source(root.to_owned(), move || (refused.take(), 1))
            .map(|item| windows_listing_entry(root, item));
        let read_attributes = |entries: &mut dyn Iterator<Item = Result<DirEntry>>| {
            entries
                .map(|entry| {
                    let entry = entry.unwrap();
                    (entry.name.display(), entry.metadata.attributes)
                })
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let bulk = read_attributes(&mut bulk);
        let fallback = read_attributes(&mut fallback);
        let read_only_path = root.join("readonly");
        assert!(Command::new("attrib")
            .arg("-r")
            .arg(read_only_path)
            .status()
            .unwrap()
            .success());

        assert_eq!(bulk, fallback);
        for (name, _, readonly, system) in cases {
            assert_eq!(bulk[name].readonly, Some(readonly), "{name}");
            assert_eq!(bulk[name].system, Some(system), "{name}");
            assert_eq!(bulk[name].executable, None, "{name}");
        }
    }

    #[test]
    fn local_bulk_listing_matches_read_dir_across_queries() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("file"), b"payload").unwrap();
        fs::create_dir(root.join("directory")).unwrap();
        fs::write(root.join("hidden"), b"secret").unwrap();
        quickthorn_platform::file_attrs::set_times(&root.join("file"), None, Some(-1)).unwrap();
        quickthorn_platform::file_attrs::set_windows_attrs(
            &root.join("hidden"),
            quickthorn_platform::file_attrs::WindowsAttrsPatch {
                hidden: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        symlink_file(root.join("file"), root.join("file-link")).unwrap();
        symlink_dir(root.join("directory"), root.join("dir-link")).unwrap();
        symlink_file(root.join("missing"), root.join("broken-link")).unwrap();
        assert!(Command::new("cmd")
            .current_dir(root)
            .args(["/d", "/c", "mklink", "/J", "junction", "directory"])
            .status()
            .unwrap()
            .success());
        for i in 0..64 {
            fs::write(root.join(format!("{}-{i}", "ž界".repeat(90))), b"").unwrap();
        }
        let mut expected = fs::read_dir(root)
            .unwrap()
            .map(entry_result_from_fs)
            .collect::<Result<Vec<_>>>()
            .unwrap();
        let provider = LocalProvider::new(root.to_owned());
        SMALL_BUFFER_QUERIES.set(Some(0));
        let mut actual = provider
            .list(
                &VPath::root(),
                ListOptions {
                    max_workers: Some(0),
                    ..ListOptions::default()
                },
            )
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        let queries = SMALL_BUFFER_QUERIES.replace(None).unwrap();
        if actual != expected {
            eprintln!("Source order or metadata differed before sorting");
        }
        expected.sort_by(|a, b| a.name.cmp(&b.name));
        actual.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(actual, expected);
        assert!(queries > 2, "expected several bulk queries, saw {queries}");
    }

    #[test]
    fn local_fallback_only_for_unsupported_first_query() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("entry"), b"payload").unwrap();
        let source = |dir: &Path, code, queries| {
            let mut error = Some(Err(io::Error::from_raw_os_error(code)));
            windows_listing_source(dir.to_owned(), move || (error.take(), queries))
        };
        const NOT_SUPPORTED: i32 = 50;
        const ACCESS_DENIED: i32 = 5;
        let expected = fs::read_dir(temp.path())
            .unwrap()
            .map(entry_result_from_fs)
            .collect::<Result<Vec<_>>>()
            .unwrap();
        let actual = source(temp.path(), NOT_SUPPORTED, 1)
            .map(|item| windows_listing_entry(temp.path(), item))
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert_eq!(actual, expected);
        for (code, queries) in [(ACCESS_DENIED, 1), (NOT_SUPPORTED, 2)] {
            let mut entries = source(temp.path(), code, queries);
            let error = entries.next().unwrap().err().expect("query failure");
            assert_eq!(error.raw_os_error(), Some(code));
            assert!(entries.next().is_none());
        }
        let mut entries = source(&temp.path().join("missing"), NOT_SUPPORTED, 1);
        assert_eq!(
            entries.next().unwrap().err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
        assert!(entries.next().is_none());
    }

    #[test]
    fn local_bulk_open_errors_are_synchronous() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("file"), b"x").unwrap();
        let provider = LocalProvider::new(temp.path().to_owned());
        let list = |name| provider.list(&VPath::parse(name).unwrap(), ListOptions::default());
        assert!(matches!(list("/missing"), Err(VfsError::NotFound { .. })));
        assert!(matches!(list("/file"), Err(VfsError::NotADirectory { .. })));
    }

    #[test]
    fn parallel_items_scales_with_storage_tier() {
        use quickthorn_platform::drives::StorageTier;
        assert_eq!(parallel_items_for_storage_tier(StorageTier::Hdd), 2);
        assert_eq!(parallel_items_for_storage_tier(StorageTier::Removable), 2);
        assert_eq!(parallel_items_for_storage_tier(StorageTier::Network), 4);
        assert_eq!(parallel_items_for_storage_tier(StorageTier::Ssd), 8);
        assert_eq!(parallel_items_for_storage_tier(StorageTier::Nvme), 8);
        assert_eq!(parallel_items_for_storage_tier(StorageTier::Unknown), 8);
    }

    #[test]
    fn delete_batch_removes_siblings_classifies_errors_and_honors_stop_and_interruption() {
        let temp = tempfile::tempdir().unwrap();
        let sub = temp.path().join("dir");
        fs::create_dir(&sub).unwrap();
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            fs::write(sub.join(name), b"hello").unwrap();
        }
        let empty_dir = temp.path().join("empty_dir");
        fs::create_dir(&empty_dir).unwrap();
        let provider = LocalProvider::new(temp.path().to_owned());

        let pa = VPath::parse("/dir/a.txt").unwrap();
        let pmissing = VPath::parse("/dir/missing.txt").unwrap();
        let pb = VPath::parse("/dir/b.txt").unwrap();
        let pc = VPath::parse("/dir/c.txt").unwrap();
        let pd = VPath::parse("/dir/d.txt").unwrap();

        // stop_on_error = true stops on `missing.txt` and leaves `b.txt` unattempted.
        let res =
            provider.delete_batch(&[&pa, &pmissing, &pb], DeleteMode::Single, true, &|| false);
        assert_eq!(res.len(), 3);
        assert!(matches!(res[0], Some(Ok(()))));
        assert!(matches!(res[1], Some(Err(VfsError::NotFound { .. }))));
        assert!(res[2].is_none());
        assert!(!sub.join("a.txt").exists());
        assert!(sub.join("b.txt").exists());

        // stop_on_error = false deletes past missing entries.
        let res =
            provider.delete_batch(&[&pmissing, &pb, &pc], DeleteMode::Single, false, &|| false);
        assert!(matches!(res[0], Some(Err(VfsError::NotFound { .. }))));
        assert!(matches!(res[1], Some(Ok(()))));
        assert!(matches!(res[2], Some(Ok(()))));
        assert!(!sub.join("b.txt").exists());
        assert!(!sub.join("c.txt").exists());

        // Interruption leaves remaining entries unattempted.
        let res = provider.delete_batch(&[&pd], DeleteMode::Single, false, &|| true);
        assert_eq!(res.len(), 1);
        assert!(res[0].is_none());
        assert!(sub.join("d.txt").exists());

        // EmptyDirectory mode removes empty dirs and rejects regular files with NotADirectory.
        let pempty = VPath::parse("/empty_dir").unwrap();
        let res =
            provider.delete_batch(&[&pempty, &pd], DeleteMode::EmptyDirectory, false, &|| {
                false
            });
        assert!(matches!(res[0], Some(Ok(()))));
        assert!(matches!(res[1], Some(Err(VfsError::NotADirectory { .. }))));
        assert!(!empty_dir.exists());
        assert!(sub.join("d.txt").exists());
    }

    #[test]
    fn copy_batch_copies_siblings_with_matching_proofs_and_falls_back_for_large_files() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("src");
        let dst = temp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        fs::write(src.join("a.txt"), b"alpha").unwrap();
        fs::write(src.join("b.txt"), b"beta").unwrap();
        fs::write(src.join("big.bin"), vec![0xABu8; 300 * 1024]).unwrap();
        fs::write(src.join("existing.txt"), b"new").unwrap();
        fs::write(dst.join("existing.txt"), b"old").unwrap();

        let provider = LocalProvider::new(temp.path().to_path_buf());
        let s_a = VPath::parse("/src/a.txt").unwrap();
        let d_a = VPath::parse("/dst/a.txt").unwrap();
        let s_b = VPath::parse("/src/b.txt").unwrap();
        let d_b = VPath::parse("/dst/b.txt").unwrap();
        let s_big = VPath::parse("/src/big.bin").unwrap();
        let d_big = VPath::parse("/dst/big.bin").unwrap();
        let s_ex = VPath::parse("/src/existing.txt").unwrap();
        let d_ex = VPath::parse("/dst/existing.txt").unwrap();

        let items = [
            CopyBatchItem {
                source: &s_a,
                dest: &d_a,
                staging_tag: None,
            },
            CopyBatchItem {
                source: &s_big,
                dest: &d_big,
                staging_tag: None,
            },
            CopyBatchItem {
                source: &s_ex,
                dest: &d_ex,
                staging_tag: None,
            },
            CopyBatchItem {
                source: &s_b,
                dest: &d_b,
                staging_tag: None,
            },
        ];

        let results = provider
            .copy_batch(
                &items,
                CopyBatchOptions {
                    no_replace: true,
                    require_proof: true,
                    direct_new_file: false,
                },
                false,
                &|| false,
            )
            .expect("LocalProvider supports copy_batch");

        assert_eq!(results.len(), 4);
        let r_a = results[0].as_ref().unwrap().as_ref().expect("a.txt copied");
        assert_eq!(r_a.bytes_copied, 5);
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"alpha");
        if provider.capabilities().strong_mutation_proof {
            let proof = r_a.proof.expect("strong proof returned for a.txt");
            assert!(
                provider.mutation_proof_matches(&d_a, &proof).unwrap(),
                "batched copy proof must match capture/verify identically"
            );
        }

        assert!(matches!(
            results[1],
            Some(Err(VfsError::FastCopyFallback { .. }))
        ));
        assert!(matches!(
            results[2],
            Some(Err(VfsError::AlreadyExists { .. }))
        ));
        assert_eq!(fs::read(dst.join("existing.txt")).unwrap(), b"old");

        let r_b = results[3].as_ref().unwrap().as_ref().expect("b.txt copied");
        assert_eq!(r_b.bytes_copied, 4);
        assert_eq!(fs::read(dst.join("b.txt")).unwrap(), b"beta");
    }

    #[cfg(windows)]
    #[test]
    fn renames_wait_for_each_other_only_in_the_same_folder() {
        let (a, b, c) = (Path::new("a"), Path::new("b"), Path::new("c"));
        let held = RenamingFolders::wait_for(a, b);
        drop(RenamingFolders::wait_for(c, c));
        let entered = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                let _folders = RenamingFolders::wait_for(c, b);
                entered.fetch_add(1, Ordering::SeqCst)
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert_eq!(entered.fetch_add(1, Ordering::SeqCst), 0);
            drop(held);
            assert_eq!(waiting.join().unwrap(), 1);
        });
        assert!(!RENAMING_FOLDERS
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == a || path == b || path == c));
    }

    #[test]
    fn rename_batch_moves_leaf_files_with_identity_and_defers_dirs_and_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();

        fs::write(src.join("a.txt"), b"alpha").unwrap();
        fs::create_dir(src.join("subdir")).unwrap();
        fs::write(src.join("existing.txt"), b"new").unwrap();
        fs::write(dst.join("existing.txt"), b"old").unwrap();
        fs::write(src.join("b.txt"), b"beta").unwrap();

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let s_a = VPath::parse("/src/a.txt").unwrap();
        let d_a = VPath::parse("/dst/a.txt").unwrap();
        let s_dir = VPath::parse("/src/subdir").unwrap();
        let d_dir = VPath::parse("/dst/subdir").unwrap();
        let s_ex = VPath::parse("/src/existing.txt").unwrap();
        let d_ex = VPath::parse("/dst/existing.txt").unwrap();
        let s_b = VPath::parse("/src/b.txt").unwrap();
        let d_b = VPath::parse("/dst/b.txt").unwrap();

        let expected_id_a = provider.capture_relocation_identity(&s_a).ok();

        let items = [
            RenameBatchItem {
                source: &s_a,
                dest: &d_a,
            },
            RenameBatchItem {
                source: &s_dir,
                dest: &d_dir,
            },
            RenameBatchItem {
                source: &s_ex,
                dest: &d_ex,
            },
            RenameBatchItem {
                source: &s_b,
                dest: &d_b,
            },
        ];

        let results = provider
            .rename_batch(
                &items,
                RenameBatchOptions {
                    no_replace: true,
                    capture_identity: true,
                },
                false,
                &|| false,
            )
            .expect("LocalProvider supports rename_batch");

        assert_eq!(results.len(), 4);
        let r_a = results[0].as_ref().unwrap().as_ref().expect("a.txt moved");
        assert!(!src.join("a.txt").exists());
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"alpha");
        if let Some(expected) = expected_id_a {
            assert_eq!(r_a.identity.as_deref(), Some(expected.as_str()));
            let after = provider
                .inspect_relocation_identity(&d_a, &expected)
                .expect("relocation identity survives rename_batch");
            assert_eq!(after, expected);
        }

        assert!(matches!(
            results[1],
            Some(Err(VfsError::FastCopyFallback { .. }))
        ));
        assert!(src.join("subdir").exists());

        assert!(matches!(
            results[2],
            Some(Err(VfsError::AlreadyExists { .. }))
        ));
        assert_eq!(fs::read(dst.join("existing.txt")).unwrap(), b"old");

        assert!(results[3].as_ref().unwrap().is_ok());
        assert!(!src.join("b.txt").exists());
        assert_eq!(fs::read(dst.join("b.txt")).unwrap(), b"beta");
    }

    #[test]
    fn dirs_only_and_summarize_dir_match_list_and_preserve_cancellation() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..80 {
            fs::write(dir.path().join(format!("file_{i:03}.txt")), b"12345").unwrap();
        }
        fs::write(dir.path().join(".dotfile"), b"77").unwrap();
        fs::write(
            dir.path().join(".quickthorn-staging.tag-abc.tmp"),
            b"999999",
        )
        .unwrap();
        fs::create_dir(dir.path().join("z_dir")).unwrap();

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let dirs_only_entries: Vec<_> = provider
            .list(
                &VPath::root(),
                ListOptions {
                    dirs_only: true,
                    ..ListOptions::default()
                },
            )
            .expect("dirs_only list")
            .collect::<Result<Vec<_>>>()
            .expect("dirs_only ok");
        assert_eq!(dirs_only_entries.len(), 1);
        assert_eq!(dirs_only_entries[0].name.display(), "z_dir");

        let cancel = std::sync::atomic::AtomicBool::new(false);
        if let Some(summary) = provider.summarize_dir(&VPath::root(), false, None, &cancel) {
            let summary = summary.expect("summarize_dir ok");
            // 80 files * 5 bytes + .dotfile (2 bytes); staging file excluded.
            assert_eq!(summary.own_bytes, 80 * 5 + 2);
            assert_eq!(summary.child_dirs.len(), 1);
            assert_eq!(summary.child_dirs[0].display(), "z_dir");
            assert!(!summary.read_error);
        }

        // Pre-cancelled summarize_dir must abort without returning Ok.
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        if let Some(summary) = provider.summarize_dir(&VPath::root(), false, None, &cancelled) {
            assert!(summary.is_err(), "cancelled summarize_dir should abort");
        }
    }
}
