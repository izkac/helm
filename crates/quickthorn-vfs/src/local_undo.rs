//! Strong local entry proofs and exact private undo-backup names.

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::error::{Result, VfsError};
use crate::local::BoundRoot;
use crate::provider::{MutationProof, UndoBackupTag};
use crate::vpath::VPath;

/// Content hash plus full fingerprint.
const PROOF_SCHEME: u8 = 4;
/// Full fingerprint only, for a file too large to read just for Undo: volume,
/// file ID, attributes, size, modification time and change time (ADR-0218).
const IDENTITY_PROOF_SCHEME: u8 = 5;
const BACKUP_PREFIX: &str = ".quickthorn-undo-v1.";
const MARKER_PREFIX: &str = ".quickthorn-undo-owner-v1.";
const DISCARD_QUARANTINE_PREFIX: &str = ".quickthorn-staging.undo-discard.";
const BACKUP_DIGEST_HEX_LEN: usize = MutationProof::TOKEN_LEN * 2;
const MARKER_MAGIC: &[u8] = b"helm-local-undo-owner-v4\0";
const CLEANUP_MAGIC: &[u8] = b"helm-local-undo-cleanup-v1\0";
const CHEAP_IDENTITY_LEN: usize = 44;
const STABLE_ENTRY_IDENTITY_LEN: usize = 20;
const FULL_ENTRY_IDENTITY_LEN: usize = 60;

#[cfg(debug_assertions)]
thread_local! {
    static OWNERSHIP_PROBE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(debug_assertions)]
pub(crate) fn ownership_probe_test_count() -> usize {
    OWNERSHIP_PROBE_COUNT.with(std::cell::Cell::get)
}

#[cfg(debug_assertions)]
thread_local! {
    static PROOF_PATH_IO_COUNTS: std::cell::Cell<(usize, usize)> = const {
        std::cell::Cell::new((0, 0))
    };
    static BACKUP_FINGERPRINT_COUNT: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
    static LOCK_HELD_WORK_COUNTS: std::cell::Cell<(usize, usize, usize)> = const {
        std::cell::Cell::new((0, 0, 0))
    };
    static RECURSIVE_WORK_COUNT: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
    static RECOVERY_DIRECTORY_VISITS: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
    static RECOVERY_BUDGET_OVERRIDE: std::cell::Cell<Option<usize>> = const {
        std::cell::Cell::new(None)
    };
}

#[cfg(debug_assertions)]
pub(crate) fn reset_proof_io_test_counts() {
    PROOF_PATH_IO_COUNTS.with(|counts| counts.set((0, 0)));
}

#[cfg(debug_assertions)]
pub(crate) fn proof_io_test_counts() -> (usize, usize) {
    PROOF_PATH_IO_COUNTS.with(std::cell::Cell::get)
}

#[cfg(debug_assertions)]
pub(crate) fn reset_backup_fingerprint_test_count() {
    BACKUP_FINGERPRINT_COUNT.with(|count| count.set(0));
}

#[cfg(debug_assertions)]
pub(crate) fn backup_fingerprint_test_count() -> usize {
    BACKUP_FINGERPRINT_COUNT.with(std::cell::Cell::get)
}

#[cfg(debug_assertions)]
pub(crate) fn reset_lock_held_work_test_counts() {
    LOCK_HELD_WORK_COUNTS.with(|counts| counts.set((0, 0, 0)));
}

#[cfg(debug_assertions)]
pub(crate) fn lock_held_work_test_counts() -> (usize, usize, usize) {
    LOCK_HELD_WORK_COUNTS.with(std::cell::Cell::get)
}

#[cfg(debug_assertions)]
pub(crate) fn reset_recursive_work_test_count() {
    RECURSIVE_WORK_COUNT.with(|count| count.set(0));
}

#[cfg(debug_assertions)]
pub(crate) fn recursive_work_test_count() -> usize {
    RECURSIVE_WORK_COUNT.with(std::cell::Cell::get)
}

#[cfg(debug_assertions)]
pub(crate) fn reset_recovery_directory_visits() {
    RECOVERY_DIRECTORY_VISITS.with(|count| count.set(0));
}

#[cfg(debug_assertions)]
pub(crate) fn recovery_directory_visits() -> usize {
    RECOVERY_DIRECTORY_VISITS.with(std::cell::Cell::get)
}

#[cfg(all(debug_assertions, any(target_os = "linux", windows)))]
pub(crate) fn record_recovery_directory_visit() {
    RECOVERY_DIRECTORY_VISITS.with(|count| count.set(count.get() + 1));
}

#[cfg(debug_assertions)]
pub(crate) fn set_recovery_budget_override(value: Option<usize>) {
    RECOVERY_BUDGET_OVERRIDE.with(|budget| budget.set(value));
}

#[cfg(all(debug_assertions, any(target_os = "linux", windows)))]
pub(crate) fn recovery_budget_override() -> Option<usize> {
    RECOVERY_BUDGET_OVERRIDE.with(std::cell::Cell::get)
}

#[cfg(debug_assertions)]
fn record_lock_held_work(opens: usize, reads: usize, recursive: usize) {
    if !crate::local::mutation_lock_is_held() {
        return;
    }
    LOCK_HELD_WORK_COUNTS.with(|counts| {
        let current = counts.get();
        counts.set((current.0 + opens, current.1 + reads, current.2 + recursive));
    });
}

#[cfg(debug_assertions)]
pub(crate) fn record_recursive_work() {
    RECURSIVE_WORK_COUNT.with(|count| count.set(count.get() + 1));
    record_lock_held_work(0, 0, 1);
}

#[cfg(debug_assertions)]
pub(crate) fn record_content_open() {
    PROOF_PATH_IO_COUNTS.with(|counts| {
        let (opens, reads) = counts.get();
        counts.set((opens + 1, reads));
    });
    record_lock_held_work(1, 0, 0);
}

#[cfg(debug_assertions)]
pub(crate) fn record_content_read() {
    PROOF_PATH_IO_COUNTS.with(|counts| {
        let (opens, reads) = counts.get();
        counts.set((opens, reads + 1));
    });
    record_lock_held_work(0, 1, 0);
}

/// Linux proves identity with device + inode, Windows with the volume serial
/// number + NTFS file ID read from an open handle (ADR-0150).
pub(crate) const fn stable_identity_supported() -> bool {
    cfg!(any(target_os = "linux", windows))
}

pub(crate) struct EntryState {
    pub(crate) directory_empty: Option<bool>,
    /// Content/shape plus identity fields that survive a same-filesystem
    /// rename. Persisted in the ownership marker.
    pub(crate) fingerprint: [u8; 32],
    proof_fingerprint: [u8; 32],
    scheme: u8,
}

pub(crate) fn capture_mutation_proof(real: &Path, path: &VPath) -> Result<MutationProof> {
    let mut no_hook = || {};
    capture_entry_state(real, path, &mut no_hook).map(|state| state.proof())
}

#[cfg(debug_assertions)]
pub(crate) fn capture_mutation_proof_with_test_hook(
    real: &Path,
    path: &VPath,
    hook: &mut dyn FnMut(),
) -> Result<MutationProof> {
    capture_entry_state(real, path, hook).map(|state| state.proof())
}

pub(crate) fn capture_entry_state(
    real: &Path,
    path: &VPath,
    hook: &mut (impl FnMut() + ?Sized),
) -> Result<EntryState> {
    if !stable_identity_supported() {
        return Err(VfsError::Unsupported {
            op: "capture_mutation_proof",
        });
    }
    let observed = observe(real).map_err(|err| map_io_error(&err, path))?;
    let before_fingerprint = observed.fingerprint.ok_or(VfsError::Unsupported {
        op: "capture_mutation_proof",
    })?;
    let before = observed.metadata;
    let is_link = observed.is_link;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"helm-local-stable-entry-v2\0");

    let mut directory_empty = None;
    if is_link {
        hasher.update(b"symlink\0");
        let target = fs::read_link(real).map_err(|err| map_io_error(&err, path))?;
        update_os_str(&mut hasher, target.as_os_str());
    } else if before.is_file() {
        hasher.update(b"file\0");
        let mut file = fs::File::open(real).map_err(|err| map_io_error(&err, path))?;
        #[cfg(debug_assertions)]
        record_content_open();
        let opened_before = open_fingerprint(&file).map_err(|err| map_io_error(&err, path))?;
        ensure_same_observation(path, &before_fingerprint, opened_before)?;
        let mut buffer = [0_u8; 64 * 1024];
        let mut first_chunk = true;
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|err| map_io_error(&err, path))?;
            if read == 0 {
                break;
            }
            #[cfg(debug_assertions)]
            record_content_read();
            hasher.update(&buffer[..read]);
            if first_chunk {
                first_chunk = false;
                hook();
            }
        }
        let opened_after = open_fingerprint(&file).map_err(|err| map_io_error(&err, path))?;
        ensure_same_observation(path, &before_fingerprint, opened_after)?;
    } else if before.is_dir() {
        hasher.update(b"directory\0");
        let entries = fs::read_dir(real).map_err(|err| map_io_error(&err, path))?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| map_io_error(&err, path))?;
            names.push(os_str_bytes(&entry.file_name()));
        }
        directory_empty = Some(names.is_empty());
        names.sort_unstable();
        hasher.update(&(names.len() as u64).to_le_bytes());
        for name in names {
            hasher.update(&(name.len() as u64).to_le_bytes());
            hasher.update(&name);
        }
    } else {
        return Err(VfsError::Unsupported {
            op: "capture_mutation_proof",
        });
    }

    let after = observe(real).map_err(|err| map_io_error(&err, path))?;
    ensure_same_observation(path, &before_fingerprint, after.fingerprint)?;
    let mut proof_hasher = hasher.clone();
    before_fingerprint.update_stable_identity(&mut hasher);
    if !is_link && before.is_dir() {
        before_fingerprint.update_directory_proof_identity(&mut proof_hasher);
    } else {
        before_fingerprint.update_full_identity(&mut proof_hasher);
    }
    Ok(EntryState {
        directory_empty,
        fingerprint: *hasher.finalize().as_bytes(),
        proof_fingerprint: *proof_hasher.finalize().as_bytes(),
        scheme: PROOF_SCHEME,
    })
}

/// The entry at `real`, seen the way `proof` was made, so that the two can be
/// compared: a file proved without reading it is not read now either.
pub(crate) fn capture_entry_state_like(
    proof: &MutationProof,
    real: &Path,
    path: &VPath,
    hook: &mut (impl FnMut() + ?Sized),
) -> Result<EntryState> {
    if proof.scheme() != IDENTITY_PROOF_SCHEME {
        return capture_entry_state(real, path, hook);
    }
    hook();
    let seen = settled_fingerprint(real)
        .map_err(|err| map_io_error(&err, path))?
        .ok_or(VfsError::Unsupported {
            op: "capture_mutation_proof",
        })?;
    let mut stable = file_proof_hasher();
    let mut full = file_proof_hasher();
    seen.update_stable_identity(&mut stable);
    seen.update_full_identity(&mut full);
    Ok(EntryState {
        directory_empty: None,
        fingerprint: *stable.finalize().as_bytes(),
        proof_fingerprint: *full.finalize().as_bytes(),
        scheme: IDENTITY_PROOF_SCHEME,
    })
}

/// The fingerprint of `real` with nobody writing to it.
///
/// Windows may settle the times of a file only when its writer closes it, so a
/// file somebody has open for writing fails here with a sharing violation.
fn settled_fingerprint(real: &Path) -> std::io::Result<Option<MetadataFingerprint>> {
    if !stable_identity_supported() {
        return Ok(None);
    }
    #[cfg(windows)]
    {
        open_fingerprint(&quickthorn_platform::locked_file::open_unwritten(real)?)
    }
    #[cfg(not(windows))]
    {
        Ok(observe(real)?.fingerprint)
    }
}

/// A complete file under its private name, as it is before it gets its own.
/// On Windows it stays open, which keeps writers out while it is renamed.
pub(crate) struct StagedIdentity {
    before: MetadataFingerprint,
    #[cfg(windows)]
    file: fs::File,
}

#[cfg(windows)]
pub(crate) fn staged_identity(staging: &Path) -> Option<StagedIdentity> {
    open_staged_identity(quickthorn_platform::locked_file::open_unwritten(staging).ok()?)
}

/// [`staged_identity`] through a handle that keeps writers out and that set the
/// file's time itself, which closing it then leaves as it is.
#[cfg(windows)]
pub(crate) fn open_staged_identity(file: fs::File) -> Option<StagedIdentity> {
    let before = open_fingerprint(&file).ok()??;
    Some(StagedIdentity { before, file })
}

#[cfg(not(windows))]
pub(crate) fn staged_identity(staging: &Path) -> Option<StagedIdentity> {
    let before = settled_fingerprint(staging).ok()??;
    Some(StagedIdentity { before })
}

impl StagedIdentity {
    /// The proof of that file now that it is `published`, without reading it.
    /// `None` when something else is there or it was changed on the way.
    pub(crate) fn published_proof(
        self,
        published: &Path,
        published_vpath: &VPath,
        bound_root: &BoundRoot,
    ) -> Option<MutationProof> {
        // The open file knows its own path. Only where that does not settle it
        // is every folder above looked at.
        #[cfg(windows)]
        let in_place = bound_root.opened_here(&self.file, published);
        #[cfg(not(windows))]
        let in_place = false;
        if !in_place && !bound_root.strong_path_supported(published_vpath) {
            return None;
        }
        #[cfg(windows)]
        let now = open_fingerprint(&self.file).ok()??;
        #[cfg(not(windows))]
        let now = settled_fingerprint(published).ok()??;
        let renamed_only = MetadataFingerprint {
            ctime_seconds: self.before.ctime_seconds,
            ctime_nanoseconds: self.before.ctime_nanoseconds,
            ..now
        } == self.before;
        renamed_only.then(|| identity_proof(now))
    }
}

/// The proof of the file somebody just wrote through `file` and nobody else
/// could open meanwhile, without its content.
#[cfg(windows)]
pub(crate) fn open_identity_proof(file: &fs::File) -> Option<MutationProof> {
    open_fingerprint(file).ok()?.map(identity_proof)
}

fn identity_proof(fingerprint: MetadataFingerprint) -> MutationProof {
    scheme_proof(IDENTITY_PROOF_SCHEME, file_proof_hasher(), fingerprint)
}

pub(crate) fn file_proof_hasher() -> blake3::Hasher {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"helm-local-stable-entry-v2\0");
    hasher.update(b"file\0");
    hasher
}

/// Pre-close handle identity captured before dropping the writer on Windows,
/// or the complete fingerprint on Unix where handle metadata is already final.
#[cfg(windows)]
pub(crate) type PreCloseProofState = (u64, u64);
#[cfg(not(windows))]
pub(crate) type PreCloseProofState = MetadataFingerprint;

/// Capture the minimal pre-close identity from `file` before closing it.
///
/// On Windows this issues a single `FileIdInfo` call (skipping `FileBasicInfo`
/// and `FileStandardInfo`); on Unix it reads the full open fingerprint.
pub(crate) fn pre_close_proof_state(file: &fs::File) -> Option<PreCloseProofState> {
    if !stable_identity_supported() {
        return None;
    }
    #[cfg(windows)]
    {
        let (vol_serial, file_id) = quickthorn_platform::fs_no_follow::file_id_only(file).ok()?;
        let inode = u64::try_from(file_id).ok()?;
        Some((vol_serial, inode))
    }
    #[cfg(not(windows))]
    {
        open_fingerprint(file).ok()?
    }
}

/// Finish a streamed proof directly from an already-open handle whose content
/// and timestamps are already finalized (zero extra open/close).
#[cfg(windows)]
pub(crate) fn open_file_proof(hasher: blake3::Hasher, file: &fs::File) -> Option<MutationProof> {
    if !stable_identity_supported() {
        return None;
    }
    let fingerprint = open_fingerprint(file).ok()??;
    Some(proof_with_fingerprint(hasher, fingerprint))
}

/// What [`capture_mutation_proof`] gives for the empty folder behind `folder`,
/// the handle that just created it on the volume `device`.
///
/// Should somebody have put something into it already, this proof no longer
/// matches the folder and Undo leaves it alone.
#[cfg(windows)]
pub(crate) fn new_folder_proof(folder: &fs::File, device: u64) -> Option<MutationProof> {
    let fingerprint = open_fingerprint(folder).ok()??;
    if fingerprint.device != device {
        return None;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"helm-local-stable-entry-v2\0");
    hasher.update(b"directory\0");
    hasher.update(&0_u64.to_le_bytes());
    fingerprint.update_directory_proof_identity(&mut hasher);
    let mut token = [0_u8; MutationProof::TOKEN_LEN];
    token.copy_from_slice(&hasher.finalize().as_bytes()[..MutationProof::TOKEN_LEN]);
    Some(MutationProof::new(PROOF_SCHEME, token))
}

/// Finish a streamed proof after `file` has been closed (Windows) or directly
/// from `pre_close` (Unix).
pub(crate) fn finish_streamed_file_proof(
    hasher: blake3::Hasher,
    pre_close: PreCloseProofState,
    written_len: u64,
    published: &Path,
) -> Option<MutationProof> {
    #[cfg(windows)]
    let fingerprint = {
        let (written_dev, written_ino) = pre_close;
        let current = observe_fingerprint(published).ok()??;
        if (current.device, current.inode, current.length)
            != (written_dev, written_ino, written_len)
        {
            return None;
        }
        current
    };
    #[cfg(not(windows))]
    let fingerprint = {
        let _ = (written_len, published);
        pre_close
    };
    Some(proof_with_fingerprint(hasher, fingerprint))
}

/// Finish a proof whose content `hasher` streamed while `file` was written,
/// after `file` was published at `published`.
///
/// Linux reads the identity from the still-open handle. Windows closes the
/// handle first, because NTFS may settle the last-write time only at close,
/// and then observes `published`, accepting it only as the same file (volume
/// and file ID) with the length that was written. A writer that slips in
/// between changes the content, so a later recapture does not match and Undo
/// refuses.
pub(crate) fn streamed_file_proof(
    hasher: blake3::Hasher,
    file: fs::File,
    published: &Path,
) -> Option<MutationProof> {
    if !stable_identity_supported() {
        return None;
    }
    #[cfg(windows)]
    let (pre_close, written_len) = {
        let written_len = file.metadata().ok()?.len();
        let pre_close = pre_close_proof_state(&file)?;
        drop(file);
        (pre_close, written_len)
    };
    #[cfg(not(windows))]
    let (pre_close, written_len) = {
        let pre_close = pre_close_proof_state(&file)?;
        let _ = file;
        (pre_close, 0)
    };
    finish_streamed_file_proof(hasher, pre_close, written_len, published)
}

/// Like [`streamed_file_proof`], when the caller already knows the exact
/// `written_len` (eliminating an extra `file.metadata()` call on Windows).
pub(crate) fn streamed_file_proof_with_len(
    hasher: blake3::Hasher,
    file: fs::File,
    written_len: u64,
    published: &Path,
) -> Option<MutationProof> {
    let pre_close = pre_close_proof_state(&file)?;
    drop(file);
    finish_streamed_file_proof(hasher, pre_close, written_len, published)
}

fn proof_with_fingerprint(
    hasher: blake3::Hasher,
    fingerprint: MetadataFingerprint,
) -> MutationProof {
    scheme_proof(PROOF_SCHEME, hasher, fingerprint)
}

fn scheme_proof(
    scheme: u8,
    mut hasher: blake3::Hasher,
    fingerprint: MetadataFingerprint,
) -> MutationProof {
    fingerprint.update_full_identity(&mut hasher);
    let finalized = hasher.finalize();
    let mut token = [0_u8; MutationProof::TOKEN_LEN];
    token.copy_from_slice(&finalized.as_bytes()[..MutationProof::TOKEN_LEN]);
    MutationProof::new(scheme, token)
}

pub(crate) struct ReadProof {
    before: MetadataFingerprint,
    hash: blake3::Hasher,
}

impl ReadProof {
    pub(crate) fn start(file: &fs::File) -> Option<Self> {
        Some(Self {
            before: open_fingerprint(file).ok()??,
            hash: file_proof_hasher(),
        })
    }

    #[cfg(windows)]
    pub(crate) fn can_restore(&self, volume: u64, length: u64) -> bool {
        const READ_ONLY_DIRECTORY_OR_REPARSE: u32 = 0x1 | 0x10 | 0x400;
        self.before.device == volume
            && self.before.length == length
            && self.before.mode & READ_ONLY_DIRECTORY_OR_REPARSE == 0
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        self.hash.update(bytes);
    }

    pub(crate) fn finish(self, file: &fs::File, bytes: u64) -> Option<MutationProof> {
        let after = open_fingerprint(file).ok()??;
        (self.before == after && after.length == bytes)
            .then(|| proof_with_fingerprint(self.hash, after))
    }

    /// [`Self::finish`] for a file that was read whole and is locked, compared
    /// with `proof`.
    #[cfg(windows)]
    pub(crate) fn matches(self, file: &fs::File, bytes: u64, proof: &MutationProof) -> bool {
        let identity = identity_proof(self.before);
        self.finish(file, bytes)
            .is_some_and(|content| content == *proof || identity == *proof)
    }
}

/// The proof of an entry nobody else can change while `entry` is open (see
/// [`quickthorn_platform::locked_file`]), made the way `like` was. `None` for a
/// link, a folder with something in it, or an entry whose identity cannot be
/// proved.
#[cfg(windows)]
pub(crate) fn locked_entry_proof(
    entry: &fs::File,
    real: &Path,
    path: &VPath,
    volume: u64,
    require_directory: bool,
    like: &MutationProof,
) -> Option<MutationProof> {
    const DIRECTORY: u32 = 0x10;
    const REPARSE_POINT: u32 = 0x400;
    let proof = ReadProof::start(entry)?;
    if proof.before.device != volume || proof.before.mode & REPARSE_POINT != 0 {
        return None;
    }
    if proof.before.mode & DIRECTORY != 0 {
        let state = capture_entry_state(real, path, &mut || {}).ok()?;
        return (state.directory_empty == Some(true)).then(|| state.proof());
    }
    if require_directory {
        return None;
    }
    if like.scheme() == IDENTITY_PROOF_SCHEME {
        return Some(identity_proof(proof.before));
    }
    read_file_proof(entry, proof)
}

/// Hash every byte of the observed file, then recheck its size, identity and
/// timestamps. A short read fails closed. The size bounds the last read so a
/// small regular file needs just one call, with no second trip to ask for EOF.
#[cfg(windows)]
fn read_file_proof(entry: &fs::File, mut proof: ReadProof) -> Option<MutationProof> {
    #[cfg(debug_assertions)]
    record_content_open();
    let bytes = proof.before.length;
    read_proof_bytes(entry, &mut proof)?;
    proof.finish(entry, bytes)
}

#[cfg(windows)]
fn read_proof_bytes(mut entry: impl Read, proof: &mut ReadProof) -> Option<()> {
    let mut buffer = [0_u8; 64 * 1024];
    let mut left = proof.before.length;
    while left != 0 {
        let size = left.min(buffer.len() as u64) as usize;
        entry.read_exact(&mut buffer[..size]).ok()?;
        #[cfg(debug_assertions)]
        record_content_read();
        proof.update(&buffer[..size]);
        left -= size as u64;
    }
    Some(())
}

fn file_backup_fingerprint(identity: &[u8; CHEAP_IDENTITY_LEN]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"helm-local-file-backup-v3\0");
    hasher.update(identity);
    *hasher.finalize().as_bytes()
}

pub(crate) fn capture_marker_fingerprint(real: &Path, path: &VPath) -> Result<[u8; 32]> {
    #[cfg(debug_assertions)]
    BACKUP_FINGERPRINT_COUNT.with(|count| count.set(count.get() + 1));
    if !stable_identity_supported() {
        return Err(VfsError::Unsupported {
            op: "stash_undo_backup",
        });
    }
    let observed = observe(real).map_err(|err| map_io_error(&err, path))?;
    if !observed.metadata.is_dir() {
        // The backup is this very file under a private name, so the file's
        // identity, size and time name it. Reading its content would make
        // replacing a large file take as long as copying it once more.
        let identity = observed.fingerprint.ok_or(VfsError::Unsupported {
            op: "stash_undo_backup",
        })?;
        return Ok(file_backup_fingerprint(&identity.cheap_bytes()));
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"helm-local-recursive-backup-v2\0");
    let mut relative = Vec::new();
    hash_recursive_entry(real, &mut relative, path, &mut hasher)?;
    Ok(*hasher.finalize().as_bytes())
}

fn hash_recursive_entry(
    real: &Path,
    relative: &mut Vec<Vec<u8>>,
    path: &VPath,
    hasher: &mut blake3::Hasher,
) -> Result<()> {
    #[cfg(debug_assertions)]
    record_recursive_work();
    let observed = observe(real).map_err(|err| map_io_error(&err, path))?;
    let before_fingerprint = observed.fingerprint.ok_or(VfsError::Unsupported {
        op: "stash_undo_backup",
    })?;
    let before = observed.metadata;
    let is_link = observed.is_link;
    hasher.update(&(relative.len() as u64).to_le_bytes());
    for segment in relative.iter() {
        hasher.update(&(segment.len() as u64).to_le_bytes());
        hasher.update(segment);
    }

    if is_link {
        hasher.update(b"symlink\0");
        let target = fs::read_link(real).map_err(|err| map_io_error(&err, path))?;
        update_os_str(hasher, target.as_os_str());
    } else if before.is_file() {
        hasher.update(b"file\0");
        let mut file = fs::File::open(real).map_err(|err| map_io_error(&err, path))?;
        #[cfg(debug_assertions)]
        record_content_open();
        let opened_before = open_fingerprint(&file).map_err(|err| map_io_error(&err, path))?;
        ensure_same_observation(path, &before_fingerprint, opened_before)?;
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|err| map_io_error(&err, path))?;
            if read == 0 {
                break;
            }
            #[cfg(debug_assertions)]
            record_content_read();
            hasher.update(&buffer[..read]);
        }
        let opened_after = open_fingerprint(&file).map_err(|err| map_io_error(&err, path))?;
        ensure_same_observation(path, &before_fingerprint, opened_after)?;
    } else if before.is_dir() {
        hasher.update(b"directory\0");
        let mut children = Vec::new();
        for entry in fs::read_dir(real).map_err(|err| map_io_error(&err, path))? {
            let entry = entry.map_err(|err| map_io_error(&err, path))?;
            children.push((os_str_bytes(&entry.file_name()), entry.path()));
        }
        children.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        hasher.update(&(children.len() as u64).to_le_bytes());
        for (name, child) in children {
            relative.push(name);
            let child_result = hash_recursive_entry(&child, relative, path, hasher);
            relative.pop();
            child_result?;
        }
    } else {
        return Err(VfsError::Unsupported {
            op: "stash_undo_backup",
        });
    }

    let after = observe(real).map_err(|err| map_io_error(&err, path))?;
    ensure_same_observation(path, &before_fingerprint, after.fingerprint)?;
    before_fingerprint.update_stable_identity(hasher);
    Ok(())
}

impl EntryState {
    pub(crate) fn proof(&self) -> MutationProof {
        let mut token = [0_u8; MutationProof::TOKEN_LEN];
        token.copy_from_slice(&self.proof_fingerprint[..MutationProof::TOKEN_LEN]);
        MutationProof::new(self.scheme, token)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct MetadataFingerprint {
    device: u64,
    inode: u64,
    mode: u32,
    length: u64,
    mtime_seconds: i64,
    mtime_nanoseconds: i64,
    ctime_seconds: i64,
    ctime_nanoseconds: i64,
}

impl MetadataFingerprint {
    fn update_stable_identity(self, hasher: &mut blake3::Hasher) {
        hasher.update(&self.device.to_le_bytes());
        hasher.update(&self.inode.to_le_bytes());
        hasher.update(&self.mode.to_le_bytes());
        hasher.update(&self.length.to_le_bytes());
        hasher.update(&self.mtime_seconds.to_le_bytes());
        hasher.update(&self.mtime_nanoseconds.to_le_bytes());
    }

    fn update_full_identity(self, hasher: &mut blake3::Hasher) {
        self.update_stable_identity(hasher);
        hasher.update(&self.ctime_seconds.to_le_bytes());
        hasher.update(&self.ctime_nanoseconds.to_le_bytes());
    }

    /// `device, inode, mode`: the identity bytes persisted in markers.
    fn stable_bytes(self) -> [u8; STABLE_ENTRY_IDENTITY_LEN] {
        let mut identity = [0_u8; STABLE_ENTRY_IDENTITY_LEN];
        identity[..8].copy_from_slice(&self.device.to_le_bytes());
        identity[8..16].copy_from_slice(&self.inode.to_le_bytes());
        identity[16..].copy_from_slice(&self.mode.to_le_bytes());
        identity
    }

    /// [`Self::stable_bytes`] plus length and modification time.
    fn cheap_bytes(self) -> [u8; CHEAP_IDENTITY_LEN] {
        let mut identity = [0_u8; CHEAP_IDENTITY_LEN];
        identity[..STABLE_ENTRY_IDENTITY_LEN].copy_from_slice(&self.stable_bytes());
        identity[20..28].copy_from_slice(&self.length.to_le_bytes());
        identity[28..36].copy_from_slice(&self.mtime_seconds.to_le_bytes());
        identity[36..44].copy_from_slice(&self.mtime_nanoseconds.to_le_bytes());
        identity
    }

    fn update_directory_proof_identity(self, hasher: &mut blake3::Hasher) {
        hasher.update(&self.device.to_le_bytes());
        hasher.update(&self.inode.to_le_bytes());
        hasher.update(&self.mode.to_le_bytes());
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn metadata_fingerprint(metadata: &fs::Metadata) -> Option<MetadataFingerprint> {
    use std::os::unix::fs::MetadataExt;

    Some(MetadataFingerprint {
        device: metadata.dev(),
        inode: metadata.ino(),
        mode: metadata.mode(),
        length: metadata.size(),
        mtime_seconds: metadata.mtime(),
        mtime_nanoseconds: metadata.mtime_nsec(),
        ctime_seconds: metadata.ctime(),
        ctime_nanoseconds: metadata.ctime_nsec(),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn metadata_fingerprint(_metadata: &fs::Metadata) -> Option<MetadataFingerprint> {
    None
}

/// NTFS identity mapped onto the POSIX-shaped fingerprint: volume serial as
/// the device, the file ID as the inode, attribute bits (less ARCHIVE) as the
/// mode, and the last-write and change times (100 ns ticks) as mtime and
/// ctime. A 128-bit file ID that does not fit 64 bits (ReFS) is refused
/// rather than truncated.
#[cfg(windows)]
fn node_fingerprint(
    info: quickthorn_platform::fs_no_follow::NodeInfo,
) -> Option<MetadataFingerprint> {
    const TICKS_PER_SECOND: i64 = 10_000_000;
    const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    // Quickthorn's own temporary names start with a dot, and a server may hide those.
    let ignored = FILE_ATTRIBUTE_ARCHIVE
        | if info.network {
            FILE_ATTRIBUTE_HIDDEN
        } else {
            0
        };
    let inode = u64::try_from(info.file_id).ok()?;
    let split = |ticks: i64| {
        (
            ticks.div_euclid(TICKS_PER_SECOND),
            ticks.rem_euclid(TICKS_PER_SECOND) * 100,
        )
    };
    let (mtime_seconds, mtime_nanoseconds) = split(info.last_write_time);
    let (ctime_seconds, ctime_nanoseconds) = split(info.change_time);
    Some(MetadataFingerprint {
        device: info.volume_serial,
        inode,
        // NTFS sets FILE_ATTRIBUTE_ARCHIVE on a rename; it is a backup-tool
        // hint, not identity, and would make every quarantine look changed.
        mode: info.attributes & !ignored,
        length: info.length,
        mtime_seconds,
        mtime_nanoseconds,
        ctime_seconds,
        ctime_nanoseconds,
    })
}

/// One no-follow observation of a node: std metadata for its kind and, where
/// the platform can prove identity, its fingerprint. On Windows both come from
/// one open handle, so the kind and the identity describe the same object.
pub(crate) struct Observed {
    pub(crate) metadata: fs::Metadata,
    pub(crate) is_link: bool,
    fingerprint: Option<MetadataFingerprint>,
}

pub(crate) fn observe(real: &Path) -> std::io::Result<Observed> {
    observe_node(real, false)
}

/// Like [`observe`], but resolving a final link (`fs::metadata`).
#[cfg(not(windows))]
fn observe_following(real: &Path) -> std::io::Result<Observed> {
    observe_node(real, true)
}

fn observe_node(real: &Path, follow: bool) -> std::io::Result<Observed> {
    #[cfg(windows)]
    {
        let file = quickthorn_platform::fs_no_follow::open_node(real, follow)?;
        let metadata = file.metadata()?;
        let is_link = if follow {
            false
        } else {
            quickthorn_platform::fs_no_follow::is_link_handle(&file)?
        };
        let fingerprint = quickthorn_platform::fs_no_follow::node_info(&file)
            .ok()
            .and_then(node_fingerprint);
        Ok(Observed {
            metadata,
            is_link,
            fingerprint,
        })
    }
    #[cfg(not(windows))]
    {
        let metadata = if follow {
            fs::metadata(real)?
        } else {
            fs::symlink_metadata(real)?
        };
        let is_link = metadata.file_type().is_symlink();
        let fingerprint = metadata_fingerprint(&metadata);
        Ok(Observed {
            metadata,
            is_link,
            fingerprint,
        })
    }
}

/// Read only the no-follow [`MetadataFingerprint`] of `real` on Windows,
/// skipping the separate `file.metadata()` and `is_link_handle()` calls that
/// [`observe`] performs for callers that also need `fs::Metadata` and link
/// classification.
#[cfg(windows)]
fn observe_fingerprint(real: &Path) -> std::io::Result<Option<MetadataFingerprint>> {
    let file = quickthorn_platform::fs_no_follow::open_node(real, false)?;
    Ok(quickthorn_platform::fs_no_follow::node_info(&file)
        .ok()
        .and_then(node_fingerprint))
}

/// The fingerprint of an already-open file.
fn open_fingerprint(file: &fs::File) -> std::io::Result<Option<MetadataFingerprint>> {
    #[cfg(windows)]
    {
        Ok(quickthorn_platform::fs_no_follow::node_info(file)
            .ok()
            .and_then(node_fingerprint))
    }
    #[cfg(not(windows))]
    {
        Ok(metadata_fingerprint(&file.metadata()?))
    }
}

/// `(device, inode, mode)` of a no-follow observation of `real`; `Ok(None)`
/// when the node exists but its identity cannot be proved.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn observe_identity(real: &Path) -> std::io::Result<Option<(u64, u64, u32)>> {
    #[cfg(windows)]
    {
        let file = quickthorn_platform::fs_no_follow::open_node(real, false)?;
        Ok(handle_identity(&file))
    }
    #[cfg(not(windows))]
    {
        Ok(observe(real)?
            .fingerprint
            .map(|fingerprint| (fingerprint.device, fingerprint.inode, fingerprint.mode)))
    }
}

#[cfg(windows)]
pub(crate) fn handle_identity(file: &fs::File) -> Option<(u64, u64, u32)> {
    const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
    let (volume_serial, file_id, attributes) =
        quickthorn_platform::fs_no_follow::node_identity(file).ok()?;
    let inode = u64::try_from(file_id).ok()?;
    Some((volume_serial, inode, attributes & !FILE_ATTRIBUTE_ARCHIVE))
}

fn ensure_same_observation(
    path: &VPath,
    expected: &MetadataFingerprint,
    actual: Option<MetadataFingerprint>,
) -> Result<()> {
    if actual.as_ref() == Some(expected) {
        return Ok(());
    }
    Err(VfsError::InvalidInput {
        message: format!("{} changed while its proof was captured", path.display()),
    })
}

#[cfg(all(test, windows))]
mod in_place_tests {
    use super::*;

    #[test]
    fn one_read_for_a_small_file_and_no_proof_for_a_short_read() {
        let mut file = tempfile::tempfile().expect("file");
        std::io::Write::write_all(&mut file, b"bytes").expect("data");
        let mut proof = ReadProof::start(&file).expect("fingerprint");
        let mut input = &b"bytes"[..];
        let mut calls = 0;
        struct Count<'a>(&'a mut &'static [u8], &'a mut usize);
        impl Read for Count<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                *self.1 += 1;
                self.0.read(buf)
            }
        }
        assert_eq!(
            read_proof_bytes(Count(&mut input, &mut calls), &mut proof),
            Some(())
        );
        assert_eq!(calls, 1);
        assert!(read_proof_bytes(&b"byte"[..], &mut proof).is_none());
    }

    /// Such a server hides a file while it has one of Quickthorn's temporary names.
    #[test]
    fn only_on_a_network_share_the_hidden_attribute_is_not_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let file = fs::File::create(dir.path().join("a.txt")).unwrap();
        for (network, same) in [(true, true), (false, false)] {
            let mut info = quickthorn_platform::fs_no_follow::node_info(&file).unwrap();
            assert!(!info.network);
            info.network = network;
            let shown = node_fingerprint(info);
            info.attributes |= 0x2;
            assert_eq!(node_fingerprint(info) == shown, same);
        }
    }

    #[test]
    fn a_file_reached_through_a_junction_is_not_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        let (file, linked) = (real.join("a.txt"), dir.path().join("link").join("a.txt"));
        fs::write(&file, b"same bytes").unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", "link", "real"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(made.status.success());
        let read = |path| {
            let input = fs::File::open(path).unwrap();
            read_file_proof(&input, ReadProof::start(&input).unwrap()).unwrap()
        };
        let proof = read(&file);
        assert_eq!(read(&linked), proof);

        let (volume, _) =
            quickthorn_platform::fs_no_follow::file_id_only(&fs::File::open(&file).unwrap())
                .unwrap();
        assert!(!file_proof_matches_in_place(&linked, &proof, volume));
        // The folder's own name may be a short or a differently spelled one.
        let file = file.canonicalize().unwrap();
        assert!(file_proof_matches_in_place(&file, &proof, volume));
        assert!(!file_proof_matches_in_place(&file, &proof, volume ^ 1));
        fs::write(&file, b"other text").unwrap();
        assert!(!file_proof_matches_in_place(&file, &proof, volume));
    }
}

/// Whether the ordinary file at `real` still has `proof` and is there without a
/// link on the way. Each look at a path costs time on Windows, so this opens it
/// once and asks the open file everything. `false` only means: look properly.
#[cfg(windows)]
pub(crate) fn file_proof_matches_in_place(real: &Path, proof: &MutationProof, volume: u64) -> bool {
    if proof.scheme() == IDENTITY_PROOF_SCHEME {
        return quickthorn_platform::locked_file::open_unwritten(real).is_ok_and(|file| {
            open_fingerprint(&file)
                .ok()
                .flatten()
                .is_some_and(|now| now.device == volume && identity_proof(now) == *proof)
                && quickthorn_platform::fs_no_follow::opened_in_place(&file, real)
        });
    }
    proof.scheme() == PROOF_SCHEME
        && quickthorn_platform::fs_no_follow::open_regular_file(real).is_ok_and(|file| {
            ReadProof::start(&file)
                .filter(|read| read.before.device == volume)
                .and_then(|read| read_file_proof(&file, read))
                .is_some_and(|current| current == *proof)
                && quickthorn_platform::fs_no_follow::opened_in_place(&file, real)
        })
}

pub(crate) fn mutation_proof_matches(
    real: &Path,
    path: &VPath,
    proof: &MutationProof,
) -> Result<bool> {
    let mut no_hook = || {};
    mutation_proof_matches_with_hook(real, path, proof, &mut no_hook)
}

pub(crate) fn mutation_proof_matches_with_hook(
    real: &Path,
    path: &VPath,
    proof: &MutationProof,
    hook: &mut (impl FnMut() + ?Sized),
) -> Result<bool> {
    if ![PROOF_SCHEME, IDENTITY_PROOF_SCHEME].contains(&proof.scheme()) {
        return Ok(false);
    }
    match capture_entry_state_like(proof, real, path, hook) {
        Ok(current) => Ok(current.proof() == *proof),
        Err(VfsError::NotFound { .. } | VfsError::NotADirectory { .. }) => Ok(false),
        Err(err) => Err(err),
    }
}

pub(crate) struct BackupPaths {
    pub(crate) backup: PathBuf,
    pub(crate) marker: PathBuf,
}

pub(crate) fn backup_paths(
    dest: &Path,
    dest_vpath: &VPath,
    tag: &UndoBackupTag,
) -> Result<BackupPaths> {
    let name = dest_vpath
        .segments()
        .last()
        .ok_or_else(|| VfsError::InvalidInput {
            message: "cannot use the provider root as an undo backup".to_owned(),
        })?;
    let parent = dest.parent().ok_or_else(|| VfsError::InvalidInput {
        message: format!("{} has no parent directory", dest_vpath.display()),
    })?;

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"helm-local-undo-backup-v1\0");
    hasher.update(&(tag.as_str().len() as u64).to_le_bytes());
    hasher.update(tag.as_str().as_bytes());
    update_os_str(&mut hasher, name.as_os_str());
    let digest = hasher.finalize();
    let encoded = hex(&digest.as_bytes()[..MutationProof::TOKEN_LEN]);
    let suffix = format!("{}.{encoded}", tag.as_str());
    Ok(BackupPaths {
        backup: parent.join(format!("{BACKUP_PREFIX}{suffix}")),
        marker: parent.join(format!("{MARKER_PREFIX}{suffix}")),
    })
}

/// Whether `name` is shaped like an undo backup or marker — the name-only
/// first step of [`is_owned_internal_path`]. Almost no real name is, so a
/// listing checks this before paying for a joined path per entry.
pub(crate) fn is_internal_name(name: &OsStr) -> bool {
    parse_internal_name(name).is_some()
}

pub(crate) fn is_owned_internal_path(path: &Path) -> bool {
    let Some((kind, suffix)) = path.file_name().and_then(parse_internal_name) else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    let backup = parent.join(format!("{BACKUP_PREFIX}{suffix}"));
    let marker = parent.join(format!("{MARKER_PREFIX}{suffix}"));
    let (candidate_backup, candidate_marker) = match kind {
        InternalKind::Backup => (path, marker.as_path()),
        InternalKind::Marker => (backup.as_path(), path),
    };
    if marker_matches_actual_pair(candidate_marker, candidate_backup, candidate_backup, suffix) {
        return true;
    }
    kind == InternalKind::Marker
        && discard_quarantine_path(candidate_backup).is_some_and(|quarantined_backup| {
            marker_matches_actual_pair(
                candidate_marker,
                candidate_backup,
                &quarantined_backup,
                suffix,
            )
        })
}

pub(crate) fn discard_quarantine_path(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let basename = path.file_name()?.to_str()?;
    Some(parent.join(format!("{DISCARD_QUARANTINE_PREFIX}{basename}")))
}

pub(crate) struct ValidatedMarker {
    pub(crate) content: Vec<u8>,
    pub(crate) cheap_identity: [u8; CHEAP_IDENTITY_LEN],
}

pub(crate) struct ValidatedCleanup {
    pub(crate) content: Vec<u8>,
    pub(crate) backup_present: bool,
    root_identity: [u8; STABLE_ENTRY_IDENTITY_LEN],
    manifest: Vec<CleanupManifestEntry>,
}

#[derive(Clone)]
struct CleanupManifestEntry {
    relative: Vec<Vec<u8>>,
    kind: u8,
    phase: u8,
    identity: Vec<u8>,
}

const CLEANUP_KIND_DIRECTORY: u8 = 1;
const CLEANUP_KIND_FILE: u8 = 2;
const CLEANUP_KIND_SYMLINK: u8 = 3;
const CLEANUP_PHASE_NOT_DIRECTORY: u8 = 0;
const CLEANUP_PHASE_PENDING_CHILDREN: u8 = 1;
const CLEANUP_PHASE_READY_TO_REMOVE: u8 = 2;

pub(crate) fn valid_marker_content(paths: &BackupPaths, path: &VPath) -> Option<ValidatedMarker> {
    valid_marker_content_at(paths, &paths.backup, &paths.marker, path)
}

pub(crate) fn valid_marker_content_at(
    logical_paths: &BackupPaths,
    actual_backup: &Path,
    actual_marker: &Path,
    path: &VPath,
) -> Option<ValidatedMarker> {
    let actual = fs::read(actual_marker).ok()?;
    let record = parse_marker(&actual)?;
    if !marker_record_matches_logical(&record, logical_paths, path) {
        return None;
    }
    let cheap_identity = cheap_entry_identity(actual_backup)?;
    if record.cheap_identity != cheap_identity
        || record.parent_identity != parent_directory_identity(actual_backup)?
    {
        return None;
    }
    let fingerprint = capture_marker_fingerprint(actual_backup, path).ok()?;
    if record.fingerprint != fingerprint {
        // Earlier versions named a file's backup by its content.
        let mut no_hook = || {};
        let content = capture_entry_state(actual_backup, path, &mut no_hook).ok()?;
        if record.fingerprint != content.fingerprint {
            return None;
        }
    }
    Some(ValidatedMarker {
        content: actual,
        cheap_identity,
    })
}

pub(crate) fn marker_parent_identity(validated: &ValidatedMarker) -> Option<[u8; 16]> {
    parse_marker(&validated.content)?
        .parent_identity
        .try_into()
        .ok()
}

pub(crate) fn physical_parent_identity(path: &Path) -> Option<[u8; 16]> {
    parent_directory_identity(path)
}

pub(crate) fn publish_cleanup_marker(
    logical_paths: &BackupPaths,
    actual_backup: &Path,
    actual_marker: &Path,
    path: &VPath,
    owner: &ValidatedMarker,
) -> Result<ValidatedCleanup> {
    let record = parse_marker(&owner.content).ok_or_else(|| VfsError::InvalidInput {
        message: format!("invalid undo ownership state for {}", path.display()),
    })?;
    if !marker_record_matches_logical(&record, logical_paths, path)
        || fs::read(actual_marker).ok().as_deref() != Some(owner.content.as_slice())
    {
        return Err(VfsError::InvalidInput {
            message: format!("undo ownership changed for {}", path.display()),
        });
    }
    let parent_identity =
        parent_directory_identity(actual_backup).ok_or(VfsError::Unsupported {
            op: "discard_undo_backup",
        })?;
    let entry_identity = stable_entry_identity(actual_backup).ok_or(VfsError::Unsupported {
        op: "discard_undo_backup",
    })?;
    let manifest = capture_cleanup_manifest(actual_backup, path)?;
    let basename =
        actual_backup
            .file_name()
            .map(os_str_bytes)
            .ok_or_else(|| VfsError::InvalidInput {
                message: "undo quarantine has no basename".to_owned(),
            })?;
    let content = cleanup_marker_content(
        &owner.content,
        &basename,
        &parent_identity,
        &entry_identity,
        &manifest,
    );

    let temp = cleanup_temp_path(actual_marker).ok_or_else(|| VfsError::InvalidInput {
        message: "undo cleanup marker has no parent".to_owned(),
    })?;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
    {
        Ok(mut file) => {
            if let Err(err) = file.write_all(&content).and_then(|()| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(&temp);
                return Err(map_io_error(&err, path));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::read(&temp).ok().as_deref() != Some(content.as_slice()) {
                return Err(VfsError::AlreadyExists {
                    path: path.display(),
                });
            }
        }
        Err(err) => return Err(map_io_error(&err, path)),
    }
    fs::rename(&temp, actual_marker).map_err(|err| map_io_error(&err, path))?;
    if let Some(parent) = actual_marker.parent() {
        sync_directory(parent).map_err(|err| map_io_error(&err, path))?;
    }
    Ok(ValidatedCleanup {
        content,
        backup_present: true,
        root_identity: entry_identity,
        manifest,
    })
}

fn cleanup_marker_content(
    owner: &[u8],
    backup_basename: &[u8],
    parent_identity: &[u8],
    entry_identity: &[u8],
    manifest: &[CleanupManifestEntry],
) -> Vec<u8> {
    let mut content = Vec::new();
    content.extend_from_slice(CLEANUP_MAGIC);
    push_field(&mut content, owner);
    push_field(&mut content, backup_basename);
    push_field(&mut content, parent_identity);
    push_field(&mut content, entry_identity);
    content.extend_from_slice(&(manifest.len() as u64).to_le_bytes());
    for entry in manifest {
        push_field(&mut content, &encode_path_identity(&entry.relative));
        content.push(entry.kind);
        content.push(entry.phase);
        push_field(&mut content, &entry.identity);
    }
    content
}

fn rewrite_cleanup_marker(
    marker: &Path,
    path: &VPath,
    cleanup: &mut ValidatedCleanup,
) -> Result<()> {
    let record = parse_cleanup(&cleanup.content).ok_or_else(|| cleanup_changed(path))?;
    let next = cleanup_marker_content(
        record.owner,
        record.backup_basename,
        record.parent_identity,
        record.entry_identity,
        &cleanup.manifest,
    );
    if fs::read(marker).ok().as_deref() != Some(cleanup.content.as_slice()) {
        return Err(cleanup_changed(path));
    }
    let temp = cleanup_temp_path(marker).ok_or_else(|| VfsError::InvalidInput {
        message: "undo cleanup marker has no parent".to_owned(),
    })?;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
    {
        Ok(mut file) => {
            if let Err(err) = file.write_all(&next).and_then(|()| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(&temp);
                return Err(map_io_error(&err, path));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::read(&temp).ok().as_deref() != Some(next.as_slice()) {
                return Err(cleanup_changed(path));
            }
        }
        Err(err) => return Err(map_io_error(&err, path)),
    }
    if fs::read(marker).ok().as_deref() != Some(cleanup.content.as_slice()) {
        return Err(cleanup_changed(path));
    }
    fs::rename(&temp, marker).map_err(|err| map_io_error(&err, path))?;
    if let Some(parent) = marker.parent() {
        sync_directory(parent).map_err(|err| map_io_error(&err, path))?;
    }
    cleanup.content = next;
    Ok(())
}

pub(crate) fn valid_cleanup_marker(
    logical_paths: &BackupPaths,
    actual_backup: &Path,
    actual_marker: &Path,
    path: &VPath,
) -> Option<ValidatedCleanup> {
    let content = fs::read(actual_marker).ok()?;
    let cleanup = parse_cleanup(&content)?;
    let owner = parse_marker(cleanup.owner)?;
    if !marker_record_matches_logical(&owner, logical_paths, path)
        || cleanup.backup_basename != actual_backup.file_name().map(os_str_bytes)?
        || cleanup.parent_identity != parent_directory_identity(actual_backup)?
    {
        return None;
    }
    let backup_present = match observe(actual_backup) {
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return None,
    };
    let root_identity = cleanup.entry_identity.try_into().ok()?;
    let manifest = cleanup.manifest;
    Some(ValidatedCleanup {
        content,
        backup_present,
        root_identity,
        manifest,
    })
}

pub(crate) fn remove_validated_cleanup(
    root: &Path,
    marker: &Path,
    path: &VPath,
    cleanup: &mut ValidatedCleanup,
    descendant_removed: &mut (impl FnMut() -> Result<()> + ?Sized),
) -> Result<()> {
    if !cleanup.backup_present {
        return Ok(());
    }
    if stable_entry_identity(root) != Some(cleanup.root_identity) {
        return Err(cleanup_changed(path));
    }
    let current = capture_cleanup_manifest(root, path)?;
    for entry in &current {
        let Some(expected) = cleanup
            .manifest
            .iter()
            .find(|expected| expected.relative == entry.relative)
        else {
            return Err(cleanup_changed(path));
        };
        let entry_path = cleanup_entry_path(root, &entry.relative)?;
        let observed = observe(&entry_path).map_err(|err| map_io_error(&err, path))?;
        if expected.kind != entry.kind || !cleanup_entry_matches(expected, &observed) {
            return Err(cleanup_changed(path));
        }
    }

    let mut entries = cleanup.manifest.clone();
    entries.retain(|entry| !entry.relative.is_empty());
    entries.sort_by(|left, right| {
        right
            .relative
            .len()
            .cmp(&left.relative.len())
            .then_with(|| right.relative.cmp(&left.relative))
    });
    let mut checkpointed = false;
    for entry in &entries {
        let entry_path = cleanup_entry_path(root, &entry.relative)?;
        let observed = match observe(&entry_path) {
            Ok(observed) => observed,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(map_io_error(&err, path)),
        };
        if !cleanup_entry_matches(entry, &observed) {
            return Err(cleanup_changed(path));
        }
        if entry.kind == CLEANUP_KIND_DIRECTORY {
            prepare_directory_removal(marker, &entry_path, path, cleanup, &entry.relative)?;
            fs::remove_dir(&entry_path).map_err(|err| map_io_error(&err, path))?;
        } else {
            remove_non_directory_entry(&entry_path, &observed, path)?;
        }
        if !checkpointed {
            checkpointed = true;
            descendant_removed()?;
        }
    }
    let root_observed = observe(root).map_err(|err| map_io_error(&err, path))?;
    let Some(root_entry) = cleanup
        .manifest
        .iter()
        .find(|entry| entry.relative.is_empty())
        .cloned()
    else {
        return Err(cleanup_changed(path));
    };
    if stable_entry_identity(root) != Some(cleanup.root_identity)
        || !cleanup_entry_matches(&root_entry, &root_observed)
    {
        return Err(cleanup_changed(path));
    }
    if root_entry.kind == CLEANUP_KIND_DIRECTORY {
        prepare_directory_removal(marker, root, path, cleanup, &[])?;
        fs::remove_dir(root).map_err(|err| map_io_error(&err, path))
    } else {
        remove_non_directory_entry(root, &root_observed, path)
    }
}

fn remove_non_directory_entry(target: &Path, observed: &Observed, path: &VPath) -> Result<()> {
    #[cfg(windows)]
    if observed.is_link {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        if (observed.metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return fs::remove_dir(target).map_err(|err| map_io_error(&err, path));
        }
    }
    let _ = observed;
    fs::remove_file(target).map_err(|err| map_io_error(&err, path))
}

fn capture_cleanup_manifest(root: &Path, path: &VPath) -> Result<Vec<CleanupManifestEntry>> {
    let observed = observe(root).map_err(|err| map_io_error(&err, path))?;
    let (kind, phase, identity) =
        cleanup_identity_for_metadata(&observed).ok_or(VfsError::Unsupported {
            op: "discard_undo_backup",
        })?;
    let mut manifest = vec![CleanupManifestEntry {
        relative: Vec::new(),
        kind,
        phase,
        identity,
    }];
    let mut relative = Vec::new();
    if kind == CLEANUP_KIND_DIRECTORY {
        capture_cleanup_directory(root, path, &mut relative, &mut manifest)?;
    }
    manifest.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(manifest)
}

fn capture_cleanup_directory(
    directory: &Path,
    path: &VPath,
    relative: &mut Vec<Vec<u8>>,
    manifest: &mut Vec<CleanupManifestEntry>,
) -> Result<()> {
    #[cfg(debug_assertions)]
    record_recursive_work();
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory).map_err(|err| map_io_error(&err, path))? {
        let entry = entry.map_err(|err| map_io_error(&err, path))?;
        entries.push((os_str_bytes(&entry.file_name()), entry.path()));
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, entry_path) in entries {
        let observed = observe(&entry_path).map_err(|err| map_io_error(&err, path))?;
        let (kind, phase, identity) =
            cleanup_identity_for_metadata(&observed).ok_or(VfsError::Unsupported {
                op: "discard_undo_backup",
            })?;
        relative.push(name);
        manifest.push(CleanupManifestEntry {
            relative: relative.clone(),
            kind,
            phase,
            identity,
        });
        if kind == CLEANUP_KIND_DIRECTORY {
            capture_cleanup_directory(&entry_path, path, relative, manifest)?;
        }
        relative.pop();
    }
    Ok(())
}

fn cleanup_identity_for_metadata(observed: &Observed) -> Option<(u8, u8, Vec<u8>)> {
    let metadata = &observed.metadata;
    let kind = if observed.is_link {
        CLEANUP_KIND_SYMLINK
    } else if metadata.is_dir() {
        CLEANUP_KIND_DIRECTORY
    } else if metadata.is_file() {
        CLEANUP_KIND_FILE
    } else {
        return None;
    };
    let fingerprint = observed.fingerprint?;
    if kind == CLEANUP_KIND_DIRECTORY {
        return Some((
            kind,
            CLEANUP_PHASE_PENDING_CHILDREN,
            fingerprint.stable_bytes().to_vec(),
        ));
    }
    Some((
        kind,
        CLEANUP_PHASE_NOT_DIRECTORY,
        fingerprint.cheap_bytes().to_vec(),
    ))
}

fn full_entry_identity(observed: &Observed) -> Option<Vec<u8>> {
    let fingerprint = observed.fingerprint?;
    let mut identity = [0_u8; FULL_ENTRY_IDENTITY_LEN];
    identity[..CHEAP_IDENTITY_LEN].copy_from_slice(&fingerprint.cheap_bytes());
    identity[44..52].copy_from_slice(&fingerprint.ctime_seconds.to_le_bytes());
    identity[52..60].copy_from_slice(&fingerprint.ctime_nanoseconds.to_le_bytes());
    Some(identity.to_vec())
}

fn cleanup_entry_matches(entry: &CleanupManifestEntry, observed: &Observed) -> bool {
    let Some((kind, _, pending_identity)) = cleanup_identity_for_metadata(observed) else {
        return false;
    };
    if kind != entry.kind {
        return false;
    }
    if kind == CLEANUP_KIND_DIRECTORY && entry.phase == CLEANUP_PHASE_READY_TO_REMOVE {
        return full_entry_identity(observed).as_deref() == Some(entry.identity.as_slice());
    }
    entry.phase
        == if kind == CLEANUP_KIND_DIRECTORY {
            CLEANUP_PHASE_PENDING_CHILDREN
        } else {
            CLEANUP_PHASE_NOT_DIRECTORY
        }
        && pending_identity == entry.identity
}

fn prepare_directory_removal(
    marker: &Path,
    directory: &Path,
    path: &VPath,
    cleanup: &mut ValidatedCleanup,
    relative: &[Vec<u8>],
) -> Result<()> {
    let mut children = fs::read_dir(directory).map_err(|err| map_io_error(&err, path))?;
    match children.next() {
        None => {}
        Some(Ok(_)) => return Err(cleanup_changed(path)),
        Some(Err(err)) => return Err(map_io_error(&err, path)),
    }
    let observed = observe(directory).map_err(|err| map_io_error(&err, path))?;
    let index = cleanup
        .manifest
        .iter()
        .position(|entry| entry.relative == relative)
        .ok_or_else(|| cleanup_changed(path))?;
    if cleanup.manifest[index].phase == CLEANUP_PHASE_PENDING_CHILDREN {
        cleanup.manifest[index].phase = CLEANUP_PHASE_READY_TO_REMOVE;
        cleanup.manifest[index].identity =
            full_entry_identity(&observed).ok_or(VfsError::Unsupported {
                op: "discard_undo_backup",
            })?;
        rewrite_cleanup_marker(marker, path, cleanup)?;
    }
    let current = observe(directory).map_err(|err| map_io_error(&err, path))?;
    if !cleanup_entry_matches(&cleanup.manifest[index], &current) {
        return Err(cleanup_changed(path));
    }
    Ok(())
}

#[cfg(unix)]
fn cleanup_entry_path(root: &Path, relative: &[Vec<u8>]) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    let mut path = root.to_path_buf();
    for segment in relative {
        path.push(std::ffi::OsString::from_vec(segment.clone()));
    }
    Ok(path)
}

/// Inverse of the Windows [`os_str_bytes`]: little-endian UTF-16 code units.
#[cfg(windows)]
fn cleanup_entry_path(root: &Path, relative: &[Vec<u8>]) -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    let mut path = root.to_path_buf();
    for segment in relative {
        if segment.len() % 2 != 0 {
            return Err(VfsError::InvalidInput {
                message: "undo cleanup manifest has an invalid name".to_owned(),
            });
        }
        let wide: Vec<u16> = segment
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        path.push(std::ffi::OsString::from_wide(&wide));
    }
    Ok(path)
}

#[cfg(not(any(unix, windows)))]
fn cleanup_entry_path(_root: &Path, _relative: &[Vec<u8>]) -> Result<PathBuf> {
    Err(VfsError::Unsupported {
        op: "discard_undo_backup",
    })
}

/// Make a rename inside `directory` durable. `std` cannot open a Windows
/// directory for flushing (that needs backup semantics and write access);
/// NTFS journals the rename itself.
fn sync_directory(directory: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let _ = directory;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::File::open(directory).and_then(|directory| directory.sync_all())
    }
}

fn cleanup_changed(path: &VPath) -> VfsError {
    VfsError::InvalidInput {
        message: format!("undo cleanup contents changed for {}", path.display()),
    }
}

pub(crate) fn validated_marker_is_unchanged(
    paths: &BackupPaths,
    validated: &ValidatedMarker,
) -> bool {
    validated_marker_at_is_unchanged(&paths.backup, &paths.marker, validated)
}

pub(crate) fn validated_marker_at_is_unchanged(
    actual_backup: &Path,
    actual_marker: &Path,
    validated: &ValidatedMarker,
) -> bool {
    fs::read(actual_marker).is_ok_and(|actual| actual == validated.content)
        && cheap_entry_identity(actual_backup) == Some(validated.cheap_identity)
}

pub(crate) struct MarkerPublication {
    pub(crate) created: bool,
    pub(crate) content: Vec<u8>,
}

pub(crate) fn create_or_validate_marker(
    paths: &BackupPaths,
    path: &VPath,
    fingerprint: &[u8; 32],
    cheap_identity: &[u8; CHEAP_IDENTITY_LEN],
) -> Result<MarkerPublication> {
    let expected =
        marker_content(paths, path, fingerprint, cheap_identity).ok_or(VfsError::Unsupported {
            op: "stash_undo_backup",
        })?;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&paths.marker)
    {
        Ok(mut marker) => {
            if let Err(err) = marker.write_all(&expected).and_then(|()| marker.sync_all()) {
                drop(marker);
                let _ = fs::remove_file(&paths.marker);
                return Err(map_io_error(&err, path));
            }
            Ok(MarkerPublication {
                created: true,
                content: expected,
            })
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::read(&paths.marker).is_ok_and(|actual| actual == expected) {
                Ok(MarkerPublication {
                    created: false,
                    content: expected,
                })
            } else {
                Err(VfsError::AlreadyExists {
                    path: path.display(),
                })
            }
        }
        Err(err) => Err(map_io_error(&err, path)),
    }
}

/// Write the marker of a backup again when a power cut kept its name but lost
/// some of its content: cut short, or zeros in place of data. Every byte that is
/// there must be the one that belongs there.
pub(crate) fn rewrite_lost_marker(paths: &BackupPaths, dest: &VPath) {
    let Some(found) = fs::metadata(&paths.marker)
        .is_ok_and(|found| found.is_file() && found.len() < 1024 * 1024)
        .then(|| fs::read(&paths.marker).ok())
        .flatten()
        .filter(|found| {
            // No sound marker has that many zeros in a row, or at its end.
            parse_marker(found).is_none()
                || found.ends_with(&[0; 8])
                || found.windows(32).any(|run| run == [0; 32])
        })
    else {
        return;
    };
    let content = || {
        let fingerprint = capture_marker_fingerprint(&paths.backup, dest).ok()?;
        let identity = cheap_entry_identity(&paths.backup)?;
        marker_content(paths, dest, &fingerprint, &identity)
    };
    let content = content().filter(|content| {
        found.len() <= content.len()
            && found
                .iter()
                .zip(content)
                .all(|(&found, &byte)| found == 0 || found == byte)
    });
    if let Some(content) = content {
        if let Ok(mut marker) = fs::OpenOptions::new().write(true).open(&paths.marker) {
            use std::io::Write as _;
            let _ = marker.write_all(&content).and_then(|()| marker.sync_all());
        }
    }
}

/// Remove the marker of a backup that is gone: a crash came between deleting or
/// restoring the backup and its marker. `true` when that was so.
pub(crate) fn remove_orphaned_marker(
    paths: &BackupPaths,
    quarantined_backup: &Path,
    dest: &VPath,
) -> bool {
    let absent = |path: &Path| {
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    };
    absent(&paths.backup)
        && absent(quarantined_backup)
        && fs::read(&paths.marker).is_ok_and(|content| {
            content.iter().all(|&byte| byte == 0)
                || parse_marker(&content)
                    .is_some_and(|record| marker_record_matches_logical(&record, paths, dest))
        })
        && fs::remove_file(&paths.marker).is_ok()
}

/// One plain file on its way into a backup, held open so that the entry that
/// was identified is the entry that is renamed.
#[cfg(windows)]
pub(crate) struct StashedFile {
    file: fs::File,
    marker: fs::File,
    paths: BackupPaths,
    real: std::path::PathBuf,
    identity: [u8; CHEAP_IDENTITY_LEN],
}

#[cfg(windows)]
impl StashedFile {
    /// Identify the file at `real` and write its marker. `None`, with nothing
    /// left behind, for anything but a plain file with a vacant backup name.
    pub(crate) fn mark(
        real: &Path,
        dest: &VPath,
        tag: &UndoBackupTag,
        parent_identity: [u8; 16],
    ) -> Option<Self> {
        use std::io::Write as _;
        use std::os::windows::fs::OpenOptionsExt as _;

        let (file, _, _) = quickthorn_platform::fs_no_follow::open_for_rename(real).ok()?;
        if !file.metadata().ok()?.is_file()
            || quickthorn_platform::fs_no_follow::is_link_handle(&file).ok()?
        {
            return None;
        }
        let identity = open_fingerprint(&file).ok()??.cheap_bytes();
        let paths = backup_paths(real, dest, tag).ok()?;
        let content = marker_record(
            &paths,
            dest,
            &file_backup_fingerprint(&identity),
            &identity,
            &parent_identity,
        );
        // Able to delete it again through the same handle.
        const WRITE_AND_DELETE: u32 = 0x4000_0000 | 0x0001_0000;
        let mut marker = fs::OpenOptions::new()
            .write(true)
            .access_mode(WRITE_AND_DELETE)
            .create_new(true)
            .open(&paths.marker)
            .ok()?;
        let written = marker.write_all(&content);
        let stashed = Self {
            file,
            marker,
            paths,
            real: real.to_owned(),
            identity,
        };
        if written.is_err() {
            stashed.forget();
            return None;
        }
        Some(stashed)
    }

    /// The folder that holds the file and its backup.
    pub(crate) fn folder(&self) -> Option<&Path> {
        self.real.parent()
    }

    /// Drop the marker; the file was not touched.
    pub(crate) fn forget(self) {
        if quickthorn_platform::locked_file::delete_open(self.marker).is_err() {
            let _ = fs::remove_file(&self.paths.marker);
        }
    }

    /// Open the backup of a file, once its marker shows that it is the one meant.
    /// `None` leaves it to the ordinary way.
    ///
    /// The identity in the marker holds the file ID, so it cannot be another
    /// file. That makes the identity of its folder, which is slow to look up
    /// while files in it change, say nothing new.
    pub(crate) fn find(real: &Path, dest: &VPath, tag: &UndoBackupTag) -> Option<Self> {
        let paths = backup_paths(real, dest, tag).ok()?;
        let mut marker = quickthorn_platform::locked_file::open_for_delete(&paths.marker).ok()?;
        let mut content = Vec::with_capacity(1024);
        marker.read_to_end(&mut content).ok()?;
        let record = parse_marker(&content)?;
        let (file, _, _) =
            quickthorn_platform::fs_no_follow::open_for_rename(&paths.backup).ok()?;
        let identity = open_fingerprint(&file).ok()??.cheap_bytes();
        if !marker_record_matches_logical(&record, &paths, dest)
            || record.cheap_identity != identity
            || record.fingerprint != file_backup_fingerprint(&identity)
        {
            return None;
        }
        Some(Self {
            file,
            marker,
            paths,
            real: real.to_owned(),
            identity,
        })
    }

    pub(crate) fn opened_here(&self, root: &crate::local::BoundRoot) -> bool {
        root.opened_here(&self.file, &self.paths.backup)
    }

    /// Give the file its own name back, which must be free by now.
    pub(crate) fn put_back(self) -> std::io::Result<()> {
        quickthorn_platform::rename_open_handle_no_replace(&self.file, &self.real)?;
        self.forget();
        Ok(())
    }

    /// Delete the file for good. `false` leaves it to the ordinary way. A crash
    /// before the marker goes too leaves a marker without a backup, for
    /// [`remove_orphaned_marker`].
    pub(crate) fn discard(self) -> bool {
        if quickthorn_platform::locked_file::delete_open(self.file).is_err() {
            return false;
        }
        if quickthorn_platform::locked_file::delete_open(self.marker).is_err() {
            let _ = fs::remove_file(&self.paths.marker);
        }
        true
    }

    /// Rename the file to its private name. `false` leaves it under its own.
    pub(crate) fn set_aside(self) -> bool {
        use quickthorn_platform::rename_open_handle_no_replace as rename;

        if !quickthorn_platform::fs_no_follow::opened_in_place(&self.file, &self.real)
            || rename(&self.file, &self.paths.backup).is_err()
        {
            self.forget();
            return false;
        }
        // Someone may have written to it since it was identified.
        let unchanged = open_fingerprint(&self.file)
            .is_ok_and(|now| now.is_some_and(|now| now.cheap_bytes() == self.identity));
        if unchanged {
            return true;
        }
        // If its own name was taken meanwhile, the backup and its marker stay,
        // and the ordinary way reports what it finds.
        if rename(&self.file, &self.real).is_ok() {
            self.forget();
        }
        false
    }
}

pub(crate) fn remove_marker_if_unchanged(
    marker: &Path,
    path: &VPath,
    expected: &[u8],
) -> Result<()> {
    if !fs::read(marker).is_ok_and(|actual| actual == expected) {
        return Ok(());
    }
    match fs::remove_file(marker) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(map_io_error(&err, path)),
    }
}

pub(crate) fn contains_owned_backup(root: &Path, path: &VPath) -> Result<bool> {
    #[cfg(debug_assertions)]
    record_recursive_work();
    let metadata = fs::symlink_metadata(root).map_err(|err| map_io_error(&err, path))?;
    if !metadata.is_dir() {
        return Ok(false);
    }
    let entries = fs::read_dir(root).map_err(|err| map_io_error(&err, path))?;
    for entry in entries {
        let entry = entry.map_err(|err| map_io_error(&err, path))?;
        let entry_path = entry.path();
        if is_owned_internal_path(&entry_path) {
            return Ok(true);
        }
        let metadata = fs::symlink_metadata(&entry_path).map_err(|err| map_io_error(&err, path))?;
        if metadata.is_dir() && contains_owned_backup(&entry_path, path)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InternalKind {
    Backup,
    Marker,
}

fn parse_internal_name(name: &OsStr) -> Option<(InternalKind, &str)> {
    if name.as_encoded_bytes().first() != Some(&b'.') {
        return None;
    }
    let name = name.to_str()?;
    if !name.is_ascii() {
        return None;
    }
    let (kind, suffix) = if let Some(suffix) = name.strip_prefix(BACKUP_PREFIX) {
        (InternalKind::Backup, suffix)
    } else {
        (InternalKind::Marker, name.strip_prefix(MARKER_PREFIX)?)
    };
    let (tag, digest) = suffix.split_once('.')?;
    let valid = !tag.is_empty()
        && tag.len() <= UndoBackupTag::MAX_LEN
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        && digest.len() == BACKUP_DIGEST_HEX_LEN
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    valid.then_some((kind, suffix))
}

fn parent_directory_identity(path: &Path) -> Option<[u8; 16]> {
    // Only the identity: asking for the times and size of a folder waits until
    // every rename that is running in it has finished.
    #[cfg(windows)]
    let (device, inode) = {
        let folder = quickthorn_platform::fs_no_follow::open_node(path.parent()?, true).ok()?;
        let (device, inode) = quickthorn_platform::fs_no_follow::file_id_only(&folder).ok()?;
        (device, u64::try_from(inode).ok()?)
    };
    #[cfg(not(windows))]
    let (device, inode) = {
        let fingerprint = observe_following(path.parent()?).ok()?.fingerprint?;
        (fingerprint.device, fingerprint.inode)
    };
    let mut identity = [0_u8; 16];
    identity[..8].copy_from_slice(&device.to_le_bytes());
    identity[8..].copy_from_slice(&inode.to_le_bytes());
    Some(identity)
}

fn stable_entry_identity(path: &Path) -> Option<[u8; STABLE_ENTRY_IDENTITY_LEN]> {
    Some(observe(path).ok()?.fingerprint?.stable_bytes())
}

pub(crate) fn cheap_entry_identity(path: &Path) -> Option<[u8; CHEAP_IDENTITY_LEN]> {
    Some(observe(path).ok()?.fingerprint?.cheap_bytes())
}

fn marker_content(
    paths: &BackupPaths,
    dest: &VPath,
    fingerprint: &[u8; 32],
    cheap_identity: &[u8; CHEAP_IDENTITY_LEN],
) -> Option<Vec<u8>> {
    let parent_identity = parent_directory_identity(&paths.backup)?;
    Some(marker_record(
        paths,
        dest,
        fingerprint,
        cheap_identity,
        &parent_identity,
    ))
}

fn marker_record(
    paths: &BackupPaths,
    dest: &VPath,
    fingerprint: &[u8; 32],
    cheap_identity: &[u8; CHEAP_IDENTITY_LEN],
    parent_identity: &[u8; 16],
) -> Vec<u8> {
    let destination = vpath_identity(dest);
    let backup = backup_identity(dest, &paths.backup);
    let basename = paths
        .backup
        .file_name()
        .map(os_str_bytes)
        .unwrap_or_default();
    let mut content = Vec::with_capacity(
        MARKER_MAGIC.len()
            + destination.len()
            + backup.len()
            + parent_identity.len()
            + cheap_identity.len()
            + basename.len()
            + 72,
    );
    content.extend_from_slice(MARKER_MAGIC);
    push_field(&mut content, &destination);
    push_field(&mut content, &backup);
    push_field(&mut content, parent_identity);
    push_field(&mut content, cheap_identity);
    push_field(&mut content, &basename);
    content.extend_from_slice(fingerprint);
    content
}

fn marker_matches_actual_pair(
    marker: &Path,
    logical_backup: &Path,
    actual_backup: &Path,
    suffix: &str,
) -> bool {
    #[cfg(debug_assertions)]
    OWNERSHIP_PROBE_COUNT.with(|count| count.set(count.get() + 1));
    let Ok(content) = fs::read(marker) else {
        return false;
    };
    let Some(record) = parse_marker(&content) else {
        return false;
    };
    let Some(logical_basename) = logical_backup.file_name().map(os_str_bytes) else {
        return false;
    };
    if record.backup_basename != logical_basename {
        return false;
    }
    let Some(actual_parent_identity) = parent_directory_identity(actual_backup) else {
        return false;
    };
    if record.parent_identity != actual_parent_identity {
        return false;
    }
    let Some(actual_cheap_identity) = cheap_entry_identity(actual_backup) else {
        return false;
    };
    if record.cheap_identity != actual_cheap_identity {
        return false;
    }
    let Some(destination_segments) = parse_path_identity(record.destination_identity) else {
        return false;
    };
    let Some(backup_segments) = parse_path_identity(record.backup_identity) else {
        return false;
    };
    if destination_segments.is_empty()
        || backup_segments.len() != destination_segments.len()
        || backup_segments[..backup_segments.len() - 1]
            != destination_segments[..destination_segments.len() - 1]
    {
        return false;
    }
    let Some((tag, _digest)) = suffix.split_once('.') else {
        return false;
    };
    backup_basename(tag, destination_segments[destination_segments.len() - 1]) == logical_basename
}

struct MarkerRecord<'a> {
    destination_identity: &'a [u8],
    backup_identity: &'a [u8],
    parent_identity: &'a [u8],
    cheap_identity: &'a [u8],
    backup_basename: &'a [u8],
    fingerprint: &'a [u8],
}

fn parse_marker(content: &[u8]) -> Option<MarkerRecord<'_>> {
    let mut remaining = content.strip_prefix(MARKER_MAGIC)?;
    let destination_identity = take_field(&mut remaining)?;
    let backup_identity = take_field(&mut remaining)?;
    let parent_identity = take_field(&mut remaining)?;
    if parent_identity.len() != 16 {
        return None;
    }
    let cheap_identity = take_field(&mut remaining)?;
    if cheap_identity.len() != CHEAP_IDENTITY_LEN {
        return None;
    }
    let backup_basename = take_field(&mut remaining)?;
    if remaining.len() != 32 {
        return None;
    }
    Some(MarkerRecord {
        destination_identity,
        backup_identity,
        parent_identity,
        cheap_identity,
        backup_basename,
        fingerprint: remaining,
    })
}

fn marker_record_matches_logical(
    record: &MarkerRecord<'_>,
    paths: &BackupPaths,
    dest: &VPath,
) -> bool {
    record.destination_identity == vpath_identity(dest)
        && record.backup_identity == backup_identity(dest, &paths.backup)
        && paths
            .backup
            .file_name()
            .map(os_str_bytes)
            .is_some_and(|basename| record.backup_basename == basename)
}

struct CleanupRecord<'a> {
    owner: &'a [u8],
    backup_basename: &'a [u8],
    parent_identity: &'a [u8],
    entry_identity: &'a [u8],
    manifest: Vec<CleanupManifestEntry>,
}

fn parse_cleanup(content: &[u8]) -> Option<CleanupRecord<'_>> {
    let mut remaining = content.strip_prefix(CLEANUP_MAGIC)?;
    let owner = take_field(&mut remaining)?;
    let backup_basename = take_field(&mut remaining)?;
    let parent_identity = take_field(&mut remaining)?;
    let entry_identity = take_field(&mut remaining)?;
    let count_bytes: [u8; 8] = remaining.get(..8)?.try_into().ok()?;
    let count = usize::try_from(u64::from_le_bytes(count_bytes)).ok()?;
    remaining = remaining.get(8..)?;
    let mut manifest = Vec::with_capacity(count);
    for _ in 0..count {
        let relative = parse_path_identity(take_field(&mut remaining)?)?
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect();
        let kind = *remaining.first()?;
        remaining = remaining.get(1..)?;
        let phase = *remaining.first()?;
        remaining = remaining.get(1..)?;
        let identity = take_field(&mut remaining)?.to_vec();
        let valid_identity = (kind == CLEANUP_KIND_DIRECTORY
            && ((phase == CLEANUP_PHASE_PENDING_CHILDREN
                && identity.len() == STABLE_ENTRY_IDENTITY_LEN)
                || (phase == CLEANUP_PHASE_READY_TO_REMOVE
                    && identity.len() == FULL_ENTRY_IDENTITY_LEN)))
            || ((kind == CLEANUP_KIND_FILE || kind == CLEANUP_KIND_SYMLINK)
                && phase == CLEANUP_PHASE_NOT_DIRECTORY
                && identity.len() == CHEAP_IDENTITY_LEN);
        if !valid_identity {
            return None;
        }
        manifest.push(CleanupManifestEntry {
            relative,
            kind,
            phase,
            identity,
        });
    }
    if parent_identity.len() != 16
        || entry_identity.len() != STABLE_ENTRY_IDENTITY_LEN
        || !remaining.is_empty()
    {
        return None;
    }
    Some(CleanupRecord {
        owner,
        backup_basename,
        parent_identity,
        entry_identity,
        manifest,
    })
}

fn cleanup_temp_path(marker: &Path) -> Option<PathBuf> {
    let parent = marker.parent()?;
    let basename = marker.file_name()?.to_str()?;
    Some(parent.join(format!(".quickthorn-staging.undo-cleanup.{basename}")))
}

fn take_field<'a>(remaining: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length_bytes: [u8; 8] = remaining.get(..8)?.try_into().ok()?;
    let length = usize::try_from(u64::from_le_bytes(length_bytes)).ok()?;
    let field = remaining.get(8..8usize.checked_add(length)?)?;
    *remaining = remaining.get(8usize.checked_add(length)?..)?;
    Some(field)
}

fn push_field(output: &mut Vec<u8>, value: &[u8]) {
    output.extend_from_slice(&(value.len() as u64).to_le_bytes());
    output.extend_from_slice(value);
}

fn vpath_identity(path: &VPath) -> Vec<u8> {
    let segments: Vec<Vec<u8>> = path
        .segments()
        .iter()
        .map(|segment| os_str_bytes(segment.as_os_str()))
        .collect();
    encode_path_identity(&segments)
}

fn backup_identity(dest: &VPath, backup: &Path) -> Vec<u8> {
    let mut segments: Vec<Vec<u8>> = dest
        .segments()
        .iter()
        .take(dest.segments().len().saturating_sub(1))
        .map(|segment| os_str_bytes(segment.as_os_str()))
        .collect();
    if let Some(name) = backup.file_name() {
        segments.push(os_str_bytes(name));
    }
    encode_path_identity(&segments)
}

fn encode_path_identity(segments: &[Vec<u8>]) -> Vec<u8> {
    let mut encoded = Vec::new();
    encoded.extend_from_slice(&(segments.len() as u64).to_le_bytes());
    for segment in segments {
        push_field(&mut encoded, segment);
    }
    encoded
}

fn parse_path_identity(mut encoded: &[u8]) -> Option<Vec<&[u8]>> {
    let count_bytes: [u8; 8] = encoded.get(..8)?.try_into().ok()?;
    let count = usize::try_from(u64::from_le_bytes(count_bytes)).ok()?;
    encoded = encoded.get(8..)?;
    let mut segments = Vec::with_capacity(count);
    for _ in 0..count {
        segments.push(take_field(&mut encoded)?);
    }
    encoded.is_empty().then_some(segments)
}

fn backup_basename(tag: &str, destination_basename: &[u8]) -> Vec<u8> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"helm-local-undo-backup-v1\0");
    hasher.update(&(tag.len() as u64).to_le_bytes());
    hasher.update(tag.as_bytes());
    hasher.update(&(destination_basename.len() as u64).to_le_bytes());
    hasher.update(destination_basename);
    let digest = hasher.finalize();
    // Encoded like every other recorded name (`os_str_bytes`): UTF-16LE on
    // Windows, so it compares with the basename read back from disk.
    os_str_bytes(OsStr::new(&format!(
        "{BACKUP_PREFIX}{tag}.{}",
        hex(&digest.as_bytes()[..MutationProof::TOKEN_LEN])
    )))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn update_os_str(hasher: &mut blake3::Hasher, value: &OsStr) {
    let bytes = os_str_bytes(value);
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(&bytes);
}

#[cfg(unix)]
fn os_str_bytes(value: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    value.as_bytes().to_vec()
}

#[cfg(windows)]
fn os_str_bytes(value: &OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    value
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>()
}

fn map_io_error(err: &std::io::Error, path: &VPath) -> VfsError {
    match err.kind() {
        std::io::ErrorKind::NotFound => VfsError::NotFound {
            path: path.display(),
        },
        std::io::ErrorKind::NotADirectory => VfsError::NotADirectory {
            path: path.display(),
        },
        _ => VfsError::Io {
            message: format!("{}: {err}", path.display()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listing skips the full ownership check for any name this rejects,
    /// so every real backup and marker name must pass it — or undo files
    /// would show up in panes.
    #[test]
    fn backup_and_marker_names_pass_the_name_pre_check() {
        let tag = UndoBackupTag::new("pre-check").expect("tag");
        let vpath = VPath::parse("/report.txt").expect("vpath");
        let paths = backup_paths(&Path::new("parent").join("report.txt"), &vpath, &tag)
            .expect("backup paths");
        for path in [&paths.backup, &paths.marker] {
            let name = path.file_name().expect("file name");
            assert!(is_internal_name(name), "{path:?} must pass the pre-check");
        }
        for ordinary in ["report.txt", "node_modules", ".git", "a.b.c", ""] {
            assert!(!is_internal_name(OsStr::new(ordinary)), "{ordinary:?}");
        }
    }
}
