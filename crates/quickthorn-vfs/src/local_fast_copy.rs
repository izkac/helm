//! LocalProvider same-provider fast copy (F75).
//!
//! Writes into the same tagged staging artefact as streaming writes, then
//! publishes with the same atomic rename. Segment size trades throughput vs
//! cancel latency; calibrated on the host that runs soak (see module constant
//! docs). Mechanism is reported for soak notes (reflink vs range-copy).

use std::cell::RefCell;
use std::fs;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use quickthorn_platform::file_attrs::FileFacts;

use crate::error::{Result, VfsError};
use crate::local::{acquire_shared_mutation_lock, BoundRoot, RootMutationLock};
use crate::local_undo::is_owned_internal_path;
#[cfg(any(windows, target_os = "macos"))]
use crate::local_write::directory_occupant;
use crate::local_write::{
    map_direct_create_err, prechecks_before_acting, publish_unless_refused,
    refuse_directory_destination, staging_basename, STAGING_PREFIX,
};
use crate::provider::{
    CopyBatchOptions, FastCopyMechanism, FastCopyOptions, FastCopyProgress, FastCopyReport,
    StagingTag,
};
use crate::vpath::VPath;

/// Bytes per `copy_file_range` segment before a control/progress callback.
///
/// **Calibration host (ext4, Linux, no FICLONE):** 64 MiB. Measured basis for
/// F75 task 4.1 — warm-cache `copy_file_range` of a 512 MiB file matched
/// native `cp`'s CFR time within noise; cancel-after-first-progress on a
/// 128 MiB (2× segment) fixture returned `Interrupted` in well under one
/// full-file copy (ops test
/// `local_fast_copy_cancel_stops_within_segment_bound_and_cleans_up`). Larger
/// segments (256 MiB) did not improve the soak gate and are unnecessary for
/// the gated mix (≤128 MiB files). Mechanism on this host: `CopyFileRange`
/// (FICLONE/`Reflink` fails on stock ext4 without reflink).
pub(crate) const FAST_COPY_SEGMENT_BYTES: u64 = 64 * 1024 * 1024;

/// Largest Windows local-drive file copied with a plain read + write into
/// the staged artefact instead of `CopyFileExW` (reported as
/// [`FastCopyMechanism::ReadWrite`]).
///
/// Measured crossover against `CopyFileExW` lies between 256 KiB and 1 MiB
/// (+29% at 256 KiB single-threaded, +4–14% at 8 threads). Now also preserves
/// last-write time and supports inline BLAKE3 undo proofs without falling back
/// to the generic streaming path.
#[cfg(windows)]
pub(crate) const SMALL_FILE_READ_WRITE_MAX_BYTES: u64 = 64 * 1024;

/// Largest file eligible for proof-producing small-file fast copy (single
/// source open + reusable thread-local buffer + inline BLAKE3 hash + staged
/// publish). Larger files are copied natively and proved by their identity
/// instead ([`crate::local_undo::StagedIdentity`]), so no copy is ever slower
/// or read again for the sake of Undo.
pub(crate) const SMALL_FILE_PROOF_MAX_BYTES: u64 = 64 * 1024;

/// Largest new file a batch writes under its own name in one go. On Windows
/// that beats `CopyFileExW` plus a rename well past the small files; those
/// above [`SMALL_FILE_PROOF_MAX_BYTES`] must have nothing besides their bytes
/// ([`quickthorn_platform::locked_file::is_plain`]), and are proved by identity.
const WHOLE_FILE_MAX_BYTES: u64 = if cfg!(windows) { 256 * 1024 } else { 64 * 1024 };

#[cfg(windows)]
const HOLDS_MORE: &str = "only the platform's own copy keeps all of the file";

thread_local! {
    static SMALL_COPY_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static VERIFY_READBACK_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn with_verify_readback_buffer<R>(capacity: usize, f: impl FnOnce(&mut Vec<u8>) -> R) -> R {
    VERIFY_READBACK_BUFFER.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        if buf.capacity() < capacity {
            buf.reserve(capacity);
        }
        let result = f(&mut buf);
        if buf.capacity() > (SMALL_FILE_PROOF_MAX_BYTES as usize).saturating_add(4096) {
            *buf = Vec::new();
        }
        result
    })
}

/// Room for a source of `len` bytes and the one more [`read_sized`] asks for.
fn with_small_copy_buffer<R>(len: u64, f: impl FnOnce(&mut Vec<u8>) -> R) -> R {
    let capacity = usize::try_from(len).unwrap_or(0).saturating_add(1);
    SMALL_COPY_BUFFER.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        if buf.capacity() < capacity {
            buf.reserve(capacity);
        }
        let result = f(&mut buf);
        // Cap retained thread-local memory to the largest file read whole.
        if buf.capacity() > (WHOLE_FILE_MAX_BYTES as usize).saturating_add(4096) {
            *buf = Vec::new();
        }
        result
    })
}

/// Read a whole small source that reported `len` bytes when it was opened.
///
/// Asks for one byte more, also when `len` is 0: a file that grew or shrank
/// since, or a virtual file whose size says nothing, is neither cut short nor
/// read without limit, but left to the streaming path.
fn read_sized(
    source: &mut fs::File,
    len: u64,
    source_os: &Path,
    bytes: &mut Vec<u8>,
) -> Result<()> {
    let expected = usize::try_from(len).unwrap_or(0);
    let probe = expected.saturating_add(1);
    bytes.resize(probe, 0);
    let mut read = 0;
    while read < probe {
        match source.read(&mut bytes[read..probe]) {
            Ok(0) => break,
            Ok(n) => {
                read += n;
                // One byte more was asked for: on Windows less than that is
                // the end of the file, and needs no second read to see it.
                if cfg!(windows) && read == expected {
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(VfsError::Io {
                    message: format!("read source {}: {err}", source_os.display()),
                });
            }
        }
    }
    if read != expected {
        return Err(VfsError::FastCopyFallback {
            message: format!(
                "source {} size changed during read (expected {expected}, read {read})",
                source_os.display()
            ),
        });
    }
    bytes.truncate(read);
    Ok(())
}

/// Copy `source_os` into a new staging file beside `dest_os`, then publish.
///
/// `dest_vpath` is the caller's spelling for errors. On success the final
/// path is complete; on interrupt/error the destination is untouched and any
/// staging artefact is removed (or left only if the process dies mid-syscall,
/// matching streaming-write orphan semantics).
pub(crate) fn fast_copy_local(
    source_os: &Path,
    dest_os: &Path,
    dest_vpath: &VPath,
    opts: &FastCopyOptions,
    mutation_lock: &RootMutationLock,
    bound_root: &BoundRoot,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<FastCopyReport> {
    let parent = dest_os.parent().ok_or_else(|| VfsError::InvalidInput {
        message: format!(
            "cannot fast-copy to {}: it has no parent directory",
            dest_vpath.display()
        ),
    })?;

    // Where the copy and the no-replace rename refuse these cases themselves
    // (`prechecks_before_acting`), nothing is stat-ed here: the caller types
    // a failure afterwards.
    if prechecks_before_acting(opts.no_replace) {
        #[cfg(test)]
        crate::local_write::record_precheck(crate::local_write::PrecheckTestEvent::Parent);
        match fs::metadata(parent) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(VfsError::NotADirectory {
                    path: parent.display().to_string(),
                })
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(VfsError::NotFound {
                    path: parent.display().to_string(),
                })
            }
            Err(err) => {
                return Err(VfsError::Io {
                    message: format!(
                        "cannot prepare fast-copy parent for {}: {err}",
                        dest_vpath.display()
                    ),
                })
            }
        }

        // A directory is refused before copying a byte. Under no-replace it
        // is reported as `AlreadyExists`, like any occupant; the streaming
        // `write` instead refuses it at open as `IsADirectory` — the runner
        // treats both as "occupied" and reads the occupant's kind from
        // metadata. Only a directory: a file occupant under no-replace is
        // found by the publishing rename itself, which is the one check that
        // cannot race.
        refuse_directory_destination(dest_os, dest_vpath, opts.no_replace)?;
    }

    if opts.direct_new_file && opts.no_replace && !opts.require_proof {
        return fast_copy_direct_new_file(
            source_os,
            dest_os,
            dest_vpath,
            opts.source_stays,
            mutation_lock,
            bound_root,
            on_segment,
        );
    }

    let staging = parent.join(staging_basename(opts.staging_tag.as_ref()));
    debug_assert!(
        staging
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(STAGING_PREFIX)),
        "staging basename must keep the hidden prefix contract"
    );

    if opts.require_proof {
        let small = fast_copy_small_with_proof(
            source_os,
            &staging,
            dest_os,
            dest_vpath,
            opts,
            mutation_lock,
            bound_root,
            on_segment,
        )?;
        if let Some(report) = small {
            return Ok(report);
        }
    }

    let result = fast_copy_into_staging(
        source_os,
        &staging,
        dest_vpath,
        opts.source_stays,
        on_segment,
    );
    match result {
        #[cfg(windows)]
        Ok((mut report, Some(open))) => {
            publish_staged(
                Some(&open),
                &staging,
                dest_os,
                dest_vpath,
                opts.no_replace,
                mutation_lock,
                bound_root,
            )?;
            report.proof = opts
                .require_proof
                .then(|| crate::local_undo::open_staged_identity(open))
                .flatten()
                .and_then(|staged| staged.published_proof(dest_os, dest_vpath, bound_root));
            Ok(report)
        }
        Ok((mut report, _)) => {
            // Elsewhere than on Windows a folder above that became a link
            // before the rename can be noticed only by looking twice.
            let staged = (opts.require_proof
                && (cfg!(windows) || bound_root.strong_path_supported(dest_vpath)))
            .then(|| crate::local_undo::staged_identity(&staging))
            .flatten();
            publish_staged(
                None,
                &staging,
                dest_os,
                dest_vpath,
                opts.no_replace,
                mutation_lock,
                bound_root,
            )?;
            report.proof =
                staged.and_then(|staged| staged.published_proof(dest_os, dest_vpath, bound_root));
            Ok(report)
        }
        Err(err) => {
            let _ = fs::remove_file(&staging);
            Err(err)
        }
    }
}

/// `None` for a file above [`SMALL_FILE_PROOF_MAX_BYTES`], with nothing done.
#[allow(clippy::too_many_arguments)]
fn fast_copy_small_with_proof(
    source_os: &Path,
    staging: &Path,
    dest_os: &Path,
    dest_vpath: &VPath,
    opts: &FastCopyOptions,
    mutation_lock: &RootMutationLock,
    bound_root: &BoundRoot,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<Option<FastCopyReport>> {
    let mut source = fs::File::open(source_os).map_err(|err| VfsError::Io {
        message: format!("open source {}: {err}", source_os.display()),
    })?;
    let meta = source.metadata().map_err(|err| VfsError::Io {
        message: format!("stat source {}: {err}", source_os.display()),
    })?;
    if meta.is_dir() {
        return Err(VfsError::IsADirectory {
            path: source_os.display().to_string(),
        });
    }
    let len = meta.len();
    if len > SMALL_FILE_PROOF_MAX_BYTES {
        return Ok(None);
    }
    #[cfg(windows)]
    if !quickthorn_platform::native_copy::is_local_drive_path(source_os)
        || !quickthorn_platform::native_copy::is_local_drive_path(staging)
    {
        return Err(VfsError::FastCopyFallback {
            message: "proof-required fast copy uses streaming on non-local Windows paths"
                .to_owned(),
        });
    }
    let facts = FileFacts::of(&meta);
    #[cfg(windows)]
    let holds_more = quickthorn_platform::locked_file::holds_more(&source, &meta);

    let mut hasher = crate::local_undo::file_proof_hasher();
    let (staged, copied) = with_small_copy_buffer(len, |bytes| {
        read_sized(&mut source, len, source_os, bytes)?;
        drop(source);
        // Hash outside the mutation lock so all worker threads run BLAKE3 in parallel.
        hasher.update(bytes);
        #[cfg(windows)]
        if holds_more {
            // Windows' own copy keeps all of it. Should the source change in
            // between, the proof does not match and Undo leaves the copy alone.
            fast_copy_into_staging(source_os, staging, dest_vpath, false, &mut |_| true)?;
            let staged = fs::File::open(staging).map_err(|err| {
                let _ = fs::remove_file(staging);
                VfsError::Io {
                    message: format!("open staged copy of {}: {err}", dest_vpath.display()),
                }
            })?;
            return Ok((staged, bytes.len() as u64));
        }
        let mut staged = facts.new_copy().open(staging).map_err(|err| VfsError::Io {
            message: format!(
                "cannot stage a fast-copy for {}: {err}",
                dest_vpath.display()
            ),
        })?;
        if let Err(err) = staged.write_all(bytes) {
            drop(staged);
            let _ = fs::remove_file(staging);
            return Err(VfsError::Io {
                message: format!("write staged copy of {}: {err}", dest_vpath.display()),
            });
        }
        let _ = facts.apply(&staged);
        Ok((staged, bytes.len() as u64))
    })?;

    if !on_segment(FastCopyProgress {
        bytes_copied: copied,
    }) {
        drop(staged);
        let _ = fs::remove_file(staging);
        return Err(interrupted());
    }

    // Check ancestor geometry outside the global mutation lock so all worker
    // threads run path checks in parallel. Re-checked after publication to
    // catch any concurrent ancestor replacement.
    let strong_before = bound_root.strong_path_supported(dest_vpath);

    {
        let _guard = match acquire_shared_mutation_lock(mutation_lock) {
            Ok(guard) => guard,
            Err(err) => {
                drop(staged);
                let _ = fs::remove_file(staging);
                return Err(err);
            }
        };
        if let Err(err) = bound_root.revalidate() {
            drop(staged);
            let _ = fs::remove_file(staging);
            return Err(err);
        }
        if is_owned_internal_path(dest_os) {
            drop(staged);
            let _ = fs::remove_file(staging);
            return Err(VfsError::InvalidInput {
                message: format!(
                    "cannot publish {} over a private undo backup",
                    dest_vpath.display()
                ),
            });
        }
        if let Err(err) = publish_unless_refused(staging, dest_os, dest_vpath, opts.no_replace) {
            drop(staged);
            let _ = fs::remove_file(staging);
            return Err(err);
        }
        #[cfg(test)]
        crate::local_write::record_publish_event(crate::local_write::PublishTestEvent::Rename);
    }

    // Finish proof observation outside the global mutation lock so all worker
    // threads close and verify published files concurrently.
    let proof = if strong_before && bound_root.strong_path_supported(dest_vpath) {
        crate::local_undo::streamed_file_proof_with_len(hasher, staged, copied, dest_os)
    } else {
        drop(staged);
        None
    };

    Ok(Some(FastCopyReport {
        bytes_copied: copied,
        mechanism: FastCopyMechanism::ReadWrite,
        proof,
    }))
}

/// One resolved sibling file pair inside [`fast_copy_batch_siblings`].
pub(crate) struct ResolvedCopySibling<'a> {
    pub(crate) source_os: PathBuf,
    pub(crate) dest_os: PathBuf,
    pub(crate) dest_vpath: &'a VPath,
    pub(crate) staging_tag: Option<&'a StagingTag>,
}

/// Amortized small-file copy for a slice of sibling files sharing one
/// `(src_parent_os, dst_parent_os)` pair.
///
/// Validates the parent directory, local-drive eligibility, ancestor geometry
/// (`strong_path_supported`), shared mutation lock, and `bound_root.revalidate`
/// once per slice instead of once per file. Any individual item that exceeds
/// [`SMALL_FILE_PROOF_MAX_BYTES`] or hits a non-regular source returns
/// `Err(VfsError::FastCopyFallback { .. })` so the caller runs the standard
/// single-item path for that item without aborting siblings.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fast_copy_batch_siblings(
    src_parent_os: &Path,
    dst_parent_os: &Path,
    siblings: &[ResolvedCopySibling<'_>],
    opts: CopyBatchOptions,
    mutation_lock: &RootMutationLock,
    bound_root: &BoundRoot,
    stop_on_error: bool,
    interrupted: &dyn Fn() -> bool,
) -> Vec<Option<Result<FastCopyReport>>> {
    fast_copy_batch_siblings_inner(
        src_parent_os,
        dst_parent_os,
        siblings,
        opts,
        mutation_lock,
        bound_root,
        stop_on_error,
        interrupted,
        None,
    )
}

pub(crate) type VerifiedBatchHooks<'a> = (
    &'a dyn Fn(&[u8]) -> [u8; 32],
    &'a mut dyn FnMut(&[(usize, u64, [u8; 32])]) -> Result<()>,
);

#[allow(clippy::too_many_arguments)]
pub(crate) fn fast_copy_batch_siblings_verified(
    src_parent_os: &Path,
    dst_parent_os: &Path,
    siblings: &[ResolvedCopySibling<'_>],
    opts: CopyBatchOptions,
    mutation_lock: &RootMutationLock,
    bound_root: &BoundRoot,
    stop_on_error: bool,
    interrupted: &dyn Fn() -> bool,
    verified: VerifiedBatchHooks<'_>,
) -> Vec<Option<Result<FastCopyReport>>> {
    fast_copy_batch_siblings_inner(
        src_parent_os,
        dst_parent_os,
        siblings,
        opts,
        mutation_lock,
        bound_root,
        stop_on_error,
        interrupted,
        Some(verified),
    )
}

#[allow(clippy::too_many_arguments)]
fn fast_copy_batch_siblings_inner(
    src_parent_os: &Path,
    dst_parent_os: &Path,
    siblings: &[ResolvedCopySibling<'_>],
    opts: CopyBatchOptions,
    mutation_lock: &RootMutationLock,
    bound_root: &BoundRoot,
    stop_on_error: bool,
    interrupted: &dyn Fn() -> bool,
    mut verified: Option<VerifiedBatchHooks<'_>>,
) -> Vec<Option<Result<FastCopyReport>>> {
    let mut outcomes: Vec<Option<Result<FastCopyReport>>> = vec![None; siblings.len()];
    if siblings.is_empty() {
        return outcomes;
    }

    let fallback_err = |msg: &str| {
        Err(VfsError::FastCopyFallback {
            message: msg.to_owned(),
        })
    };

    #[cfg(windows)]
    if !quickthorn_platform::native_copy::is_local_drive_path(src_parent_os)
        || !quickthorn_platform::native_copy::is_local_drive_path(dst_parent_os)
    {
        for slot in &mut outcomes {
            *slot = Some(fallback_err(
                "batched small-file copy requires local Windows drive paths",
            ));
        }
        return outcomes;
    }
    #[cfg(not(windows))]
    let _ = src_parent_os;

    let prechecks = prechecks_before_acting(opts.no_replace);
    if prechecks {
        match fs::metadata(dst_parent_os) {
            Ok(meta) if meta.is_dir() => {}
            _ => {
                // Let the single-item path type missing/non-directory parents identically.
                for slot in &mut outcomes {
                    *slot = Some(fallback_err("destination parent needs per-item validation"));
                }
                return outcomes;
            }
        }
    }

    // Both ways of writing a new file under its own name take one shared
    // mutation lock and one root revalidation for the entire sibling slice.
    // Never used when verifying: a checked file is published after its digest
    // is on record.
    //
    // - On Windows the new file is locked and deletes itself until it is
    //   complete, which gives what staging gives without the rename.
    // - Elsewhere fast write mode (ADR-0197) creates the file and writes it.
    let direct = cfg!(windows) || opts.direct_new_file && !opts.require_proof;
    if verified.is_none() && opts.no_replace && direct {
        let _guard = match acquire_shared_mutation_lock(mutation_lock) {
            Ok(guard) => guard,
            Err(err) => {
                if stop_on_error {
                    outcomes[0] = Some(Err(err));
                } else {
                    for slot in &mut outcomes {
                        *slot = Some(Err(err.clone()));
                    }
                }
                return outcomes;
            }
        };
        if let Err(err) = bound_root.revalidate() {
            if stop_on_error {
                outcomes[0] = Some(Err(err));
            } else {
                for slot in &mut outcomes {
                    *slot = Some(Err(err.clone()));
                }
            }
            return outcomes;
        }
        #[cfg(windows)]
        let (Ok(source_folder), Ok(dest_folder)) = (
            quickthorn_platform::locked_file::Folder::open(src_parent_os),
            quickthorn_platform::locked_file::Folder::open(dst_parent_os),
        ) else {
            for slot in &mut outcomes {
                *slot = Some(fallback_err("a folder needs per-item validation"));
            }
            return outcomes;
        };
        // The open folder cannot be renamed or replaced, nor can those above
        // it, so where it is now is where it stays. Only an unusual spelling
        // needs a look at every folder on the way, before and after.
        #[cfg(windows)]
        let pinned =
            opts.require_proof && bound_root.opened_here(dest_folder.handle(), dst_parent_os);
        #[cfg(not(windows))]
        let pinned = false;
        let strong = pinned
            || opts.require_proof && bound_root.strong_path_supported(siblings[0].dest_vpath);
        for (idx, item) in siblings.iter().enumerate() {
            if interrupted() {
                break;
            }
            if is_owned_internal_path(&item.dest_os) {
                outcomes[idx] = Some(Err(VfsError::InvalidInput {
                    message: format!(
                        "cannot publish {} over a private undo backup",
                        item.dest_vpath.display()
                    ),
                }));
                if stop_on_error {
                    break;
                }
                continue;
            }
            #[cfg(windows)]
            let res = copy_one_locked_small(&source_folder, &dest_folder, item, strong);
            #[cfg(not(windows))]
            let res = copy_one_direct_small(&item.source_os, &item.dest_os, item.dest_vpath);
            let hard_fail =
                matches!(&res, Err(err) if !matches!(err, VfsError::FastCopyFallback { .. }));
            outcomes[idx] = Some(res);
            if stop_on_error && hard_fail {
                break;
            }
        }
        if strong && !pinned && !bound_root.strong_path_supported(siblings[0].dest_vpath) {
            for report in outcomes.iter_mut().flatten().flatten() {
                report.proof = None;
            }
        }
        return outcomes;
    }

    // Check ancestor geometry ONCE for the shared destination parent before staging.
    let strong_before = if opts.require_proof {
        bound_root.strong_path_supported(siblings[0].dest_vpath)
    } else {
        false
    };

    struct StagedEntry<'a> {
        idx: usize,
        staging: PathBuf,
        dest_os: &'a Path,
        dest_vpath: &'a VPath,
        staged: fs::File,
        copied: u64,
        digest: Option<[u8; 32]>,
        mtime_pinned: bool,
        hasher: Option<blake3::Hasher>,
        pre_close: Option<crate::local_undo::PreCloseProofState>,
    }

    let mut staged_entries: Vec<StagedEntry<'_>> = Vec::with_capacity(siblings.len());

    // Phase A (off mutation lock): read small sources, hash inline, write staging files.
    for (idx, item) in siblings.iter().enumerate() {
        if interrupted() {
            break;
        }
        if prechecks {
            if let Err(err) =
                refuse_directory_destination(&item.dest_os, item.dest_vpath, opts.no_replace)
            {
                outcomes[idx] = Some(Err(err));
                if stop_on_error {
                    break;
                }
                continue;
            }
        }
        #[cfg(windows)]
        let open_src = quickthorn_platform::open_sequential_read(&item.source_os);
        #[cfg(not(windows))]
        let open_src = fs::File::open(&item.source_os);
        let Ok(mut source) = open_src else {
            outcomes[idx] = Some(fallback_err("source open deferred to per-item path"));
            continue;
        };
        let Ok(meta) = source.metadata() else {
            outcomes[idx] = Some(fallback_err("source metadata deferred to per-item path"));
            continue;
        };
        if meta.is_dir() || !meta.is_file() {
            outcomes[idx] = Some(fallback_err("non-regular source deferred to per-item path"));
            continue;
        }
        let len = meta.len();
        if len > SMALL_FILE_PROOF_MAX_BYTES {
            outcomes[idx] = Some(fallback_err(
                "file exceeds small-file batch limit; use single-item fast_copy/streaming",
            ));
            continue;
        }
        #[cfg(windows)]
        if quickthorn_platform::locked_file::holds_more(&source, &meta) {
            outcomes[idx] = Some(fallback_err(HOLDS_MORE));
            continue;
        }
        let facts = FileFacts::of(&meta);
        let staging = dst_parent_os.join(staging_basename(item.staging_tag));
        let mut hasher = opts
            .require_proof
            .then(crate::local_undo::file_proof_hasher);

        let write_res = with_small_copy_buffer(len, |bytes| {
            read_sized(&mut source, len, &item.source_os, bytes)?;
            drop(source);
            let source_digest = verified.as_ref().map(|(digest_fn, _)| digest_fn(bytes));
            if let Some(h) = hasher.as_mut() {
                h.update(bytes);
            }
            #[cfg(windows)]
            let staged_open = if source_digest.is_some() {
                quickthorn_platform::create_staging_file_rw(&staging)
            } else {
                quickthorn_platform::create_staging_file(&staging)
            };
            #[cfg(not(windows))]
            let staged_open = facts
                .new_copy()
                .read(source_digest.is_some())
                .open(&staging);
            let mut staged = staged_open.map_err(|err| VfsError::Io {
                message: format!(
                    "cannot stage a fast-copy for {}: {err}",
                    item.dest_vpath.display()
                ),
            })?;
            if let Err(err) = staged.write_all(bytes) {
                drop(staged);
                let _ = fs::remove_file(&staging);
                return Err(VfsError::Io {
                    message: format!("write staged copy of {}: {err}", item.dest_vpath.display()),
                });
            }
            let mtime_pinned = facts.apply(&staged).is_ok();
            if let (Some(expected_digest), Some((digest_fn, _))) =
                (source_digest, verified.as_ref())
            {
                let readback_res = with_verify_readback_buffer(bytes.len(), |readback| {
                    staged
                        .seek(SeekFrom::Start(0))
                        .map_err(|err| VfsError::VerifyUnreadable {
                            path: item.dest_vpath.display(),
                            message: format!("seek staged copy: {err}"),
                        })?;
                    if !bytes.is_empty() {
                        readback.resize(bytes.len(), 0);
                        staged
                            .read_exact(readback)
                            .map_err(|err| VfsError::VerifyUnreadable {
                                path: item.dest_vpath.display(),
                                message: format!("readback staged copy: {err}"),
                            })?;
                    }
                    // Verify no trailing bytes exist beyond `bytes.len()`.
                    let mut extra = [0u8; 1];
                    match staged.read(&mut extra) {
                        Ok(0) => {}
                        Ok(_) => {
                            return Err(VfsError::VerifyMismatch {
                                path: item.dest_vpath.display(),
                            });
                        }
                        Err(err) => {
                            return Err(VfsError::VerifyUnreadable {
                                path: item.dest_vpath.display(),
                                message: format!("verify staged eof: {err}"),
                            });
                        }
                    }
                    let actual_digest = digest_fn(readback);
                    if actual_digest != expected_digest {
                        return Err(VfsError::VerifyMismatch {
                            path: item.dest_vpath.display(),
                        });
                    }
                    Ok(())
                });
                if let Err(err) = readback_res {
                    drop(staged);
                    let _ = fs::remove_file(&staging);
                    return Err(err);
                }
            }
            Ok((staged, bytes.len() as u64, mtime_pinned, source_digest))
        });

        match write_res {
            Ok((staged, copied, mtime_pinned, digest)) => {
                // On Windows, when `mtime_pinned` is true we capture the full
                // proof directly from the open handle after in-handle rename;
                // otherwise capture the pre-close ID for the post-close fallback.
                let pre_close = if cfg!(windows) && strong_before && !mtime_pinned {
                    crate::local_undo::pre_close_proof_state(&staged)
                } else {
                    None
                };
                staged_entries.push(StagedEntry {
                    idx,
                    staging,
                    dest_os: &item.dest_os,
                    dest_vpath: item.dest_vpath,
                    staged,
                    copied,
                    digest,
                    mtime_pinned,
                    hasher,
                    pre_close,
                });
            }
            Err(err) => {
                outcomes[idx] = Some(Err(err));
                if stop_on_error {
                    break;
                }
            }
        }
    }

    if staged_entries.is_empty() {
        return outcomes;
    }

    let cleanup_remaining = |entries: Vec<StagedEntry<'_>>| {
        for entry in entries {
            drop(entry.staged);
            let _ = fs::remove_file(&entry.staging);
        }
    };

    // Durable verification checkpoint strictly BEFORE publishing any staged
    // file. If checkpointing fails, abandon every staging file so nothing
    // publishes without its journaled digest.
    if let Some((_, before_publish)) = verified.as_mut() {
        if interrupted() {
            cleanup_remaining(staged_entries);
            return outcomes;
        }
        let checkpoints: Vec<(usize, u64, [u8; 32])> = staged_entries
            .iter()
            .filter_map(|entry| entry.digest.map(|digest| (entry.idx, entry.copied, digest)))
            .collect();
        if let Err(err) = before_publish(&checkpoints) {
            let first_idx = staged_entries[0].idx;
            if stop_on_error {
                outcomes[first_idx] = Some(Err(err));
            } else {
                for entry in &staged_entries {
                    outcomes[entry.idx] = Some(Err(err.clone()));
                }
            }
            cleanup_remaining(staged_entries);
            return outcomes;
        }
    }

    // Phase B (ONE shared mutation lock + ONE root revalidation + ONE post-publish geometry check).
    let mut published: Vec<StagedEntry<'_>> = Vec::with_capacity(staged_entries.len());
    let strong_after = {
        let _guard = match acquire_shared_mutation_lock(mutation_lock) {
            Ok(guard) => guard,
            Err(err) => {
                let first_idx = staged_entries[0].idx;
                if stop_on_error {
                    outcomes[first_idx] = Some(Err(err));
                } else {
                    for entry in &staged_entries {
                        outcomes[entry.idx] = Some(Err(err.clone()));
                    }
                }
                cleanup_remaining(staged_entries);
                return outcomes;
            }
        };
        if let Err(err) = bound_root.revalidate() {
            let first_idx = staged_entries[0].idx;
            if stop_on_error {
                outcomes[first_idx] = Some(Err(err));
            } else {
                for entry in &staged_entries {
                    outcomes[entry.idx] = Some(Err(err.clone()));
                }
            }
            cleanup_remaining(staged_entries);
            return outcomes;
        }

        let mut iter = staged_entries.into_iter();
        while let Some(entry) = iter.next() {
            if interrupted() {
                drop(entry.staged);
                let _ = fs::remove_file(&entry.staging);
                cleanup_remaining(iter.collect());
                break;
            }
            if is_owned_internal_path(entry.dest_os) {
                drop(entry.staged);
                let _ = fs::remove_file(&entry.staging);
                outcomes[entry.idx] = Some(Err(VfsError::InvalidInput {
                    message: format!(
                        "cannot publish {} over a private undo backup",
                        entry.dest_vpath.display()
                    ),
                }));
                if stop_on_error {
                    cleanup_remaining(iter.collect());
                    break;
                }
                continue;
            }
            #[cfg(windows)]
            let publish_res = publish_open(
                &entry.staged,
                &entry.staging,
                entry.dest_os,
                entry.dest_vpath,
                opts.no_replace,
            );
            #[cfg(not(windows))]
            let publish_res = publish_unless_refused(
                &entry.staging,
                entry.dest_os,
                entry.dest_vpath,
                opts.no_replace,
            );
            match publish_res {
                Ok(()) => {
                    #[cfg(test)]
                    crate::local_write::record_publish_event(
                        crate::local_write::PublishTestEvent::Rename,
                    );
                    published.push(entry);
                }
                Err(err) => {
                    drop(entry.staged);
                    let _ = fs::remove_file(&entry.staging);
                    outcomes[entry.idx] = Some(Err(err));
                    if stop_on_error {
                        cleanup_remaining(iter.collect());
                        break;
                    }
                }
            }
        }
        strong_before && bound_root.strong_path_supported(siblings[0].dest_vpath)
    };

    // Phase C (off mutation lock): capture proofs and close handles.
    for entry in published {
        let StagedEntry {
            idx,
            dest_os,
            staged,
            copied,
            mtime_pinned,
            hasher,
            pre_close,
            ..
        } = entry;
        #[cfg(windows)]
        let proof = if strong_after {
            if let Some(h) = hasher {
                if mtime_pinned {
                    let direct = crate::local_undo::open_file_proof(h, &staged);
                    drop(staged);
                    direct
                } else {
                    drop(staged);
                    pre_close.and_then(|pre| {
                        crate::local_undo::finish_streamed_file_proof(h, pre, copied, dest_os)
                    })
                }
            } else {
                drop(staged);
                None
            }
        } else {
            drop(staged);
            None
        };
        #[cfg(not(windows))]
        let proof = {
            let _ = (mtime_pinned, pre_close);
            // Only now: publishing the name moves the change time the proof
            // holds, and an earlier one would make Undo refuse this file.
            hasher.filter(|_| strong_after).and_then(|h| {
                crate::local_undo::streamed_file_proof_with_len(h, staged, copied, dest_os)
            })
        };
        outcomes[idx] = Some(Ok(FastCopyReport {
            bytes_copied: copied,
            mechanism: FastCopyMechanism::ReadWrite,
            proof,
        }));
    }

    outcomes
}

/// A small file opened, checked and read for a batch copy.
fn read_small_source<R>(
    source_os: &Path,
    opened: io::Result<fs::File>,
    write: impl FnOnce(FileFacts, &[u8]) -> Result<R>,
) -> Result<R> {
    let deferred = |message: &str| VfsError::FastCopyFallback {
        message: message.to_owned(),
    };
    let mut source = opened.map_err(|_| deferred("source open deferred to per-item path"))?;
    #[cfg(windows)]
    let seen = quickthorn_platform::locked_file::Source::of(&source);
    #[cfg(not(windows))]
    let seen = source.metadata();
    let seen = seen.map_err(|_| deferred("source metadata deferred to per-item path"))?;
    #[cfg(windows)]
    let (len, regular, facts) = (seen.len, !seen.is_dir, seen.facts);
    #[cfg(not(windows))]
    let (len, regular, facts) = (seen.len(), seen.is_file(), FileFacts::of(&seen));
    if !regular {
        return Err(deferred("non-regular source deferred to per-item path"));
    }
    if len > WHOLE_FILE_MAX_BYTES {
        return Err(deferred("file exceeds small-file batch limit"));
    }
    #[cfg(windows)]
    if seen.holds_more || len > SMALL_FILE_PROOF_MAX_BYTES && !seen.is_plain {
        return Err(deferred(HOLDS_MORE));
    }
    with_small_copy_buffer(len, |bytes| {
        read_sized(&mut source, len, source_os, bytes)?;
        drop(source);
        write(facts, bytes)
    })
}

/// Copy one small file under its final name, locked and self-deleting until
/// it is complete ([`quickthorn_platform::locked_file`]).
///
/// Anything but an occupied name falls back to the per-item path, which stages.
#[cfg(windows)]
fn copy_one_locked_small(
    source_folder: &quickthorn_platform::locked_file::Folder,
    dest_folder: &quickthorn_platform::locked_file::Folder,
    item: &ResolvedCopySibling<'_>,
    want_proof: bool,
) -> Result<FastCopyReport> {
    use quickthorn_platform::locked_file;

    let (dest_os, dest_vpath) = (item.dest_os.as_path(), item.dest_vpath);
    let leaf = |path: &Path| path.file_name().unwrap_or_default().to_owned();
    let (source_name, dest_name) = (leaf(&item.source_os), leaf(dest_os));

    let deferred = |err: io::Error| VfsError::FastCopyFallback {
        message: format!("cannot write {} in place: {err}", dest_vpath.display()),
    };
    let opened = source_folder.read(&source_name);
    read_small_source(&item.source_os, opened, |facts, bytes| {
        let small = bytes.len() as u64 <= SMALL_FILE_PROOF_MAX_BYTES;
        let hasher = (want_proof && small).then(|| {
            let mut hasher = crate::local_undo::file_proof_hasher();
            hasher.update(bytes);
            hasher
        });
        let mut copy = dest_folder
            .create_unfinished(&dest_name, bytes.len() as u64)
            .map_err(
                |err| match map_direct_create_err(err, dest_os, dest_vpath) {
                    VfsError::Io { message } => VfsError::FastCopyFallback { message },
                    occupied => occupied,
                },
            )?;
        copy.write_all(bytes).map_err(deferred)?;
        locked_file::finish(&copy, facts).map_err(deferred)?;
        #[cfg(test)]
        crate::local_write::record_publish_event(
            crate::local_write::PublishTestEvent::LockedComplete,
        );
        Ok(FastCopyReport {
            bytes_copied: bytes.len() as u64,
            mechanism: FastCopyMechanism::ReadWrite,
            proof: match hasher {
                Some(hasher) => crate::local_undo::open_file_proof(hasher, &copy),
                None if want_proof => crate::local_undo::open_identity_proof(&copy),
                None => None,
            },
        })
    })
}

#[cfg(not(windows))]
fn copy_one_direct_small(
    source_os: &Path,
    dest_os: &Path,
    dest_vpath: &VPath,
) -> Result<FastCopyReport> {
    let copied = read_small_source(source_os, fs::File::open(source_os), |facts, bytes| {
        let mut dst = facts
            .new_copy()
            .open(dest_os)
            .map_err(|err| map_direct_create_err(err, dest_os, dest_vpath))?;
        if let Err(err) = dst.write_all(bytes) {
            drop(dst);
            let _ = fs::remove_file(dest_os);
            return Err(VfsError::Io {
                message: format!("write {}: {err}", dest_vpath.display()),
            });
        }
        let _ = facts.apply(&dst);
        drop(dst);
        Ok(bytes.len() as u64)
    })?;
    #[cfg(test)]
    crate::local_write::record_publish_event(crate::local_write::PublishTestEvent::DirectComplete);
    Ok(FastCopyReport {
        bytes_copied: copied,
        mechanism: FastCopyMechanism::ReadWrite,
        proof: None,
    })
}

/// Opt-in fast write mode (ADR-0197): copy directly into a brand-new `dest_os`
/// using exclusive creation (`create_new` / `COPY_FILE_FAIL_IF_EXISTS` /
/// `clonefile`), skipping `.quickthorn-staging.*` staging, rename, and BLAKE3 undo
/// proofs. Existing occupants are refused atomically with `AlreadyExists` and
/// left untouched; partial files created by this attempt are removed on error
/// or cancellation.
fn fast_copy_direct_new_file(
    source_os: &Path,
    dest_os: &Path,
    dest_vpath: &VPath,
    source_stays: bool,
    mutation_lock: &RootMutationLock,
    bound_root: &BoundRoot,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<FastCopyReport> {
    #[cfg(not(windows))]
    let _ = source_stays;
    let _guard = acquire_shared_mutation_lock(mutation_lock)?;
    bound_root.revalidate()?;
    if is_owned_internal_path(dest_os) {
        return Err(VfsError::InvalidInput {
            message: format!(
                "cannot publish {} over a private undo backup",
                dest_vpath.display()
            ),
        });
    }

    #[cfg(windows)]
    let report =
        windows_fast_copy_direct(source_os, dest_os, dest_vpath, source_stays, on_segment)?;
    #[cfg(target_os = "linux")]
    let report = linux_fast_copy_direct(source_os, dest_os, dest_vpath, on_segment)?;
    #[cfg(target_os = "macos")]
    let report = macos_fast_copy_direct(source_os, dest_os, dest_vpath, on_segment)?;
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    let report: FastCopyReport = {
        let _ = (source_os, dest_os, dest_vpath, on_segment);
        return Err(VfsError::Unsupported { op: "fast_copy" });
    };

    #[cfg(test)]
    crate::local_write::record_publish_event(crate::local_write::PublishTestEvent::DirectComplete);
    Ok(report)
}

#[cfg(windows)]
fn windows_fast_copy_direct(
    source_os: &Path,
    dest_os: &Path,
    dest_vpath: &VPath,
    source_stays: bool,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<FastCopyReport> {
    use quickthorn_platform::native_copy::{is_local_drive_path, NativeCopyOutcome};

    let mut opened = None;
    if is_local_drive_path(source_os) && is_local_drive_path(dest_os) {
        let mut source = fs::File::open(source_os).map_err(|err| VfsError::Io {
            message: format!("open source {}: {err}", source_os.display()),
        })?;
        let meta = source.metadata().map_err(|err| VfsError::Io {
            message: format!("stat source {}: {err}", source_os.display()),
        })?;
        if meta.is_dir() {
            return Err(VfsError::IsADirectory {
                path: source_os.display().to_string(),
            });
        }
        let len = meta.len();
        if len <= SMALL_FILE_READ_WRITE_MAX_BYTES
            && !quickthorn_platform::locked_file::holds_more(&source, &meta)
        {
            let facts = FileFacts::of(&meta);
            let copied = with_small_copy_buffer(len, |bytes| {
                read_sized(&mut source, len, source_os, bytes)?;
                drop(source);
                let mut dst = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dest_os)
                    .map_err(|err| map_direct_create_err(err, dest_os, dest_vpath))?;
                if let Err(err) = dst.write_all(bytes) {
                    drop(dst);
                    let _ = fs::remove_file(dest_os);
                    return Err(VfsError::Io {
                        message: format!("write {}: {err}", dest_vpath.display()),
                    });
                }
                let _ = facts.apply(&dst);
                drop(dst);
                Ok(bytes.len() as u64)
            })?;
            if !on_segment(FastCopyProgress {
                bytes_copied: copied,
            }) {
                let _ = fs::remove_file(dest_os);
                return Err(interrupted());
            }
            return Ok(FastCopyReport {
                bytes_copied: copied,
                mechanism: FastCopyMechanism::ReadWrite,
                proof: None,
            });
        }
        opened = Some((source, meta));
    }

    let mut forwarded = 0u64;
    let mut transferred = 0u64;
    let (outcome, mechanism, open) =
        windows_platform_copy(opened, source_os, dest_os, source_stays, &mut |total| {
            transferred = total;
            if total.saturating_sub(forwarded) < FAST_COPY_SEGMENT_BYTES {
                return true;
            }
            forwarded = total;
            on_segment(FastCopyProgress {
                bytes_copied: total,
            })
        })
        .map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                return VfsError::AlreadyExists {
                    path: dest_vpath.display(),
                };
            }
            if let Some(dir_err) = directory_occupant(dest_os, dest_vpath) {
                return dir_err;
            }
            map_copy_file_ex_err(err, source_os, dest_vpath)
        })?;

    drop(open);
    let bytes = match outcome {
        NativeCopyOutcome::Cancelled => return Err(interrupted()),
        NativeCopyOutcome::Completed { bytes } => bytes,
    };
    if (forwarded < transferred || transferred == 0)
        && !on_segment(FastCopyProgress {
            bytes_copied: transferred,
        })
    {
        let _ = fs::remove_file(dest_os);
        return Err(interrupted());
    }
    Ok(FastCopyReport {
        bytes_copied: bytes,
        mechanism,
        proof: None,
    })
}

#[cfg(target_os = "linux")]
fn linux_fast_copy_direct(
    source_os: &Path,
    dest_os: &Path,
    dest_vpath: &VPath,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<FastCopyReport> {
    let src = File::open(source_os).map_err(|err| map_io(err, source_os, "open source"))?;
    let src_meta = src
        .metadata()
        .map_err(|err| map_io(err, source_os, "stat source"))?;
    let len = src_meta.len();
    let facts = FileFacts::of(&src_meta);

    let dst = facts
        .new_copy()
        .open(dest_os)
        .map_err(|err| map_direct_create_err(err, dest_os, dest_vpath))?;

    let result = (|| -> Result<FastCopyReport> {
        if try_ficlone(&src, &dst) {
            if !on_segment(FastCopyProgress { bytes_copied: len }) {
                return Err(interrupted());
            }
            return Ok(FastCopyReport {
                bytes_copied: len,
                mechanism: FastCopyMechanism::Reflink,
                proof: None,
            });
        }

        let _ = advise_sequential(&src);
        let mut offset_src: u64 = 0;
        let mut offset_dst: u64 = 0;
        while offset_dst < len {
            let want = (len - offset_dst).min(FAST_COPY_SEGMENT_BYTES);
            let copied =
                copy_file_range_loop(&src, &mut offset_src, &dst, &mut offset_dst, want)
                    .map_err(|err| map_copy_file_range_err(err, source_os, dest_os, dest_vpath))?;
            if copied == 0 {
                return Err(VfsError::Io {
                    message: format!(
                        "copy_file_range returned 0 before completing {} ({} of {} bytes)",
                        dest_vpath.display(),
                        offset_dst,
                        len
                    ),
                });
            }
            if !on_segment(FastCopyProgress {
                bytes_copied: offset_dst,
            }) {
                return Err(interrupted());
            }
        }
        Ok(FastCopyReport {
            bytes_copied: offset_dst,
            mechanism: FastCopyMechanism::CopyFileRange,
            proof: None,
        })
    })();

    if result.is_err() {
        drop(dst);
        let _ = fs::remove_file(dest_os);
    } else {
        let _ = facts.apply(&dst);
    }
    result
}

#[cfg(target_os = "macos")]
fn macos_fast_copy_direct(
    source_os: &Path,
    dest_os: &Path,
    dest_vpath: &VPath,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<FastCopyReport> {
    let src_c = std::ffi::CString::new(source_os.as_os_str().as_encoded_bytes()).map_err(|_| {
        VfsError::InvalidInput {
            message: format!(
                "source path is not a valid C string: {}",
                source_os.display()
            ),
        }
    })?;
    let dst_c = std::ffi::CString::new(dest_os.as_os_str().as_encoded_bytes()).map_err(|_| {
        VfsError::InvalidInput {
            message: format!("dest path is not a valid C string: {}", dest_os.display()),
        }
    })?;

    // SAFETY: null-terminated paths we just built; clonefile fails with EEXIST
    // if `dest_os` already exists.
    let rc = unsafe { libc::clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
    if rc == 0 {
        let len = fs::metadata(dest_os)
            .map(|m| m.len())
            .map_err(|err| map_io(err, dest_os, "stat clonefile result"))?;
        if !on_segment(FastCopyProgress { bytes_copied: len }) {
            let _ = fs::remove_file(dest_os);
            return Err(interrupted());
        }
        return Ok(FastCopyReport {
            bytes_copied: len,
            mechanism: FastCopyMechanism::CloneFile,
            proof: None,
        });
    }
    let clone_err = io::Error::last_os_error();
    if clone_err.kind() == io::ErrorKind::AlreadyExists {
        return Err(VfsError::AlreadyExists {
            path: dest_vpath.display(),
        });
    }
    if let Some(dir_err) = directory_occupant(dest_os, dest_vpath) {
        return Err(dir_err);
    }

    let mut src = File::open(source_os).map_err(|err| map_io(err, source_os, "open source"))?;
    let facts = src
        .metadata()
        .map(|meta| FileFacts::of(&meta))
        .map_err(|err| map_io(err, source_os, "stat source"))?;
    let mut dst = facts
        .new_copy()
        .open(dest_os)
        .map_err(|err| map_direct_create_err(err, dest_os, dest_vpath))?;
    let result = (|| -> Result<FastCopyReport> {
        let mut buf = vec![0u8; (FAST_COPY_SEGMENT_BYTES as usize).min(1024 * 1024)];
        let mut copied = 0u64;
        let mut since_cb = 0u64;
        loop {
            let n = src
                .read(&mut buf)
                .map_err(|err| map_io(err, source_os, "read"))?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])
                .map_err(|err| map_io(err, dest_os, "write"))?;
            copied += n as u64;
            since_cb += n as u64;
            if since_cb >= FAST_COPY_SEGMENT_BYTES {
                since_cb = 0;
                if !on_segment(FastCopyProgress {
                    bytes_copied: copied,
                }) {
                    return Err(interrupted());
                }
            }
        }
        if (since_cb > 0 || copied == 0)
            && !on_segment(FastCopyProgress {
                bytes_copied: copied,
            })
        {
            return Err(interrupted());
        }
        Ok(FastCopyReport {
            bytes_copied: copied,
            mechanism: FastCopyMechanism::ReadWrite,
            proof: None,
        })
    })();
    if result.is_err() {
        drop(dst);
        let _ = fs::remove_file(dest_os);
    } else {
        let _ = facts.apply(&dst);
    }
    result
}

/// [`publish_unless_refused`] through `open`, a handle on the staged file that
/// may rename it.
#[cfg(windows)]
fn publish_open(
    open: &fs::File,
    staging: &Path,
    dest: &Path,
    dest_vpath: &VPath,
    no_replace: bool,
) -> Result<()> {
    if !no_replace {
        return publish_unless_refused(staging, dest, dest_vpath, no_replace);
    }
    match quickthorn_platform::rename_open_handle_no_replace(open, dest) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(VfsError::AlreadyExists {
            path: dest_vpath.display(),
        }),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ) =>
        {
            publish_unless_refused(staging, dest, dest_vpath, no_replace)
        }
        Err(err) => Err(
            directory_occupant(dest, dest_vpath).unwrap_or(VfsError::Io {
                message: format!("publishing {}: {err}", dest_vpath.display()),
            }),
        ),
    }
}

/// Publish a staged file. `open` is a handle on it that may rename it, which
/// spares opening it anew.
fn publish_staged(
    open: Option<&fs::File>,
    staging: &Path,
    dest: &Path,
    dest_vpath: &VPath,
    no_replace: bool,
    mutation_lock: &RootMutationLock,
    bound_root: &BoundRoot,
) -> Result<()> {
    let _guard = match acquire_shared_mutation_lock(mutation_lock) {
        Ok(guard) => guard,
        Err(err) => {
            let _ = fs::remove_file(staging);
            return Err(err);
        }
    };
    if let Err(err) = bound_root.revalidate() {
        let _ = fs::remove_file(staging);
        return Err(err);
    }
    if is_owned_internal_path(dest) {
        let _ = fs::remove_file(staging);
        return Err(VfsError::InvalidInput {
            message: format!(
                "cannot publish {} over a private undo backup",
                dest_vpath.display()
            ),
        });
    }
    #[cfg(windows)]
    let published = match open {
        Some(open) => publish_open(open, staging, dest, dest_vpath, no_replace),
        None => publish_unless_refused(staging, dest, dest_vpath, no_replace),
    };
    #[cfg(not(windows))]
    let published = {
        let _ = open;
        publish_unless_refused(staging, dest, dest_vpath, no_replace)
    };
    if let Err(err) = published {
        let _ = fs::remove_file(staging);
        return Err(err);
    }
    #[cfg(test)]
    crate::local_write::record_publish_event(crate::local_write::PublishTestEvent::Rename);
    Ok(())
}

/// Fill the staging file. Some ways of copying give it back open, with the
/// source's time and flags set, for [`publish_staged`].
fn fast_copy_into_staging(
    source_os: &Path,
    staging: &Path,
    dest_vpath: &VPath,
    source_stays: bool,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<(FastCopyReport, Option<fs::File>)> {
    #[cfg(not(windows))]
    let _ = source_stays;
    #[cfg(target_os = "linux")]
    {
        linux_fast_copy(source_os, staging, dest_vpath, on_segment).map(|report| (report, None))
    }
    #[cfg(target_os = "macos")]
    {
        macos_fast_copy(source_os, staging, dest_vpath, on_segment).map(|report| (report, None))
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    {
        let _ = (source_os, staging, dest_vpath, on_segment);
        Err(VfsError::Unsupported { op: "fast_copy" })
    }
    #[cfg(windows)]
    {
        windows_fast_copy(source_os, staging, dest_vpath, source_stays, on_segment)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (source_os, staging, dest_vpath, on_segment);
        Err(VfsError::Unsupported { op: "fast_copy" })
    }
}

#[cfg(target_os = "linux")]
fn linux_fast_copy(
    source_os: &Path,
    staging: &Path,
    dest_vpath: &VPath,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<FastCopyReport> {
    let src = File::open(source_os).map_err(|err| map_io(err, source_os, "open source"))?;
    #[cfg(debug_assertions)]
    crate::local_undo::record_content_open();
    let src_meta = src
        .metadata()
        .map_err(|err| map_io(err, source_os, "stat source"))?;
    let len = src_meta.len();
    let facts = FileFacts::of(&src_meta);

    let dst = facts.new_copy().open(staging).map_err(|err| VfsError::Io {
        message: format!(
            "cannot stage a fast-copy for {}: {err}",
            dest_vpath.display()
        ),
    })?;

    // Reflink first on capable same-fs targets (FICLONE). Success copies the
    // whole file in one shot; still report one progress tick so the engine's
    // per-segment Control check runs.
    if try_ficlone(&src, &dst) {
        if !on_segment(FastCopyProgress { bytes_copied: len }) {
            return Err(interrupted());
        }
        let _ = facts.apply(&dst);
        return Ok(FastCopyReport {
            bytes_copied: len,
            mechanism: FastCopyMechanism::Reflink,
            proof: None,
        });
    }

    // Match the access-pattern hint used by native cp before range-copying.
    // It is advisory: unsupported filesystems must not change copy correctness.
    let _ = advise_sequential(&src);

    // Fall through to copy_file_range in bounded segments.
    let mut offset_src: u64 = 0;
    let mut offset_dst: u64 = 0;
    while offset_dst < len {
        #[cfg(debug_assertions)]
        crate::local_undo::record_content_read();
        let want = (len - offset_dst).min(FAST_COPY_SEGMENT_BYTES);
        let copied = copy_file_range_loop(&src, &mut offset_src, &dst, &mut offset_dst, want)
            .map_err(|err| map_copy_file_range_err(err, source_os, staging, dest_vpath))?;
        if copied == 0 {
            // Unexpected EOF / short file mid-copy — treat as hard failure.
            return Err(VfsError::Io {
                message: format!(
                    "copy_file_range returned 0 before completing {} ({} of {} bytes)",
                    dest_vpath.display(),
                    offset_dst,
                    len
                ),
            });
        }
        if !on_segment(FastCopyProgress {
            bytes_copied: offset_dst,
        }) {
            return Err(interrupted());
        }
    }

    // Deliberately no fsync/fdatasync: atomic rename still gives process-crash
    // never-observable-incomplete; power-loss durability matches native `cp`
    // (the §3 baseline), which does not fsync. The streaming publish and the
    // segmented std copy behave alike (vfs-write delta, design D1).
    let _ = facts.apply(&dst);
    Ok(FastCopyReport {
        bytes_copied: offset_dst,
        mechanism: FastCopyMechanism::CopyFileRange,
        proof: None,
    })
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static FORCE_FICLONE_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, target_os = "linux"))]
struct ForceFicloneFailureGuard {
    previous: bool,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(all(test, target_os = "linux"))]
impl Drop for ForceFicloneFailureGuard {
    fn drop(&mut self) {
        FORCE_FICLONE_FAILURE.with(|force| force.set(self.previous));
    }
}

#[cfg(all(test, target_os = "linux"))]
fn force_ficlone_failure() -> ForceFicloneFailureGuard {
    let previous = FORCE_FICLONE_FAILURE.with(|force| force.replace(true));
    ForceFicloneFailureGuard {
        previous,
        _not_send: std::marker::PhantomData,
    }
}

#[cfg(target_os = "linux")]
fn try_ficlone(src: &File, dst: &File) -> bool {
    #[cfg(test)]
    if FORCE_FICLONE_FAILURE.with(std::cell::Cell::get) {
        return false;
    }

    // FICLONE: _IOW(0x94, 9, int) — clone src into dst (reflink). libc's
    // `FICLONE` is already typed as `Ioctl` (c_ulong on gnu, c_int on musl),
    // matching whatever `ioctl`'s second parameter expects on each target —
    // a locally hardcoded `c_ulong` compiles on gnu but not musl.
    // SAFETY: both fds are open files we own; ioctl either clones or fails.
    let rc = unsafe { libc::ioctl(dst.as_raw_fd(), libc::FICLONE, src.as_raw_fd()) };
    rc == 0
}

#[cfg(all(test, target_os = "linux"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxFastCopyTestEvent {
    SequentialAdvice,
    CopyFileRange,
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static LINUX_FAST_COPY_TEST_EVENTS: std::cell::RefCell<Option<Vec<LinuxFastCopyTestEvent>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, target_os = "linux"))]
fn observe_linux_fast_copy_events() {
    LINUX_FAST_COPY_TEST_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
}

#[cfg(all(test, target_os = "linux"))]
fn take_linux_fast_copy_events() -> Vec<LinuxFastCopyTestEvent> {
    LINUX_FAST_COPY_TEST_EVENTS.with(|events| events.borrow_mut().take().unwrap_or_default())
}

#[cfg(all(test, target_os = "linux"))]
fn record_linux_fast_copy_event(event: LinuxFastCopyTestEvent) {
    LINUX_FAST_COPY_TEST_EVENTS.with(|events| {
        if let Some(events) = events.borrow_mut().as_mut() {
            events.push(event);
        }
    });
}

#[cfg(target_os = "linux")]
fn advise_sequential(src: &File) -> io::Result<()> {
    #[cfg(test)]
    record_linux_fast_copy_event(LinuxFastCopyTestEvent::SequentialAdvice);

    // SAFETY: `src` is an open file we own; posix_fadvise only records an
    // advisory access pattern and returns an error number directly.
    let rc = unsafe { libc::posix_fadvise(src.as_raw_fd(), 0, 0, libc::POSIX_FADV_SEQUENTIAL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc))
    }
}

#[cfg(target_os = "linux")]
fn copy_file_range_loop(
    src: &File,
    offset_src: &mut u64,
    dst: &File,
    offset_dst: &mut u64,
    mut remaining: u64,
) -> io::Result<u64> {
    #[cfg(test)]
    record_linux_fast_copy_event(LinuxFastCopyTestEvent::CopyFileRange);

    use std::os::unix::io::AsRawFd;
    let mut total = 0u64;
    let mut off_src = i64::try_from(*offset_src).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "source offset does not fit off64_t",
        )
    })?;
    let mut off_dst = i64::try_from(*offset_dst).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "dest offset does not fit off64_t",
        )
    })?;
    while remaining > 0 {
        let chunk = usize::try_from(remaining.min(usize::MAX as u64)).unwrap_or(usize::MAX);
        // SAFETY: fds and offsets are valid for these open files.
        let n = unsafe {
            libc::copy_file_range(
                src.as_raw_fd(),
                &mut off_src,
                dst.as_raw_fd(),
                &mut off_dst,
                chunk,
                0,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            return Err(err);
        }
        if n == 0 {
            break;
        }
        let n = n as u64;
        total += n;
        remaining -= n;
    }
    *offset_src = u64::try_from(off_src).unwrap_or(0);
    *offset_dst = u64::try_from(off_dst).unwrap_or(0);
    Ok(total)
}

#[cfg(target_os = "linux")]
fn map_copy_file_range_err(
    err: io::Error,
    source_os: &Path,
    staging: &Path,
    dest_vpath: &VPath,
) -> VfsError {
    if err.raw_os_error() == Some(libc::EXDEV) {
        return VfsError::CrossDevice {
            from: source_os.display().to_string(),
            to: dest_vpath.display(),
        };
    }
    // Filesystems that reject copy_file_range → typed fallback, not a failed item.
    match err.raw_os_error() {
        Some(libc::EINVAL) | Some(libc::EOPNOTSUPP) | Some(libc::ENOSYS) => {
            VfsError::FastCopyFallback {
                message: format!(
                    "copy_file_range unsupported for {} → {}: {err}",
                    source_os.display(),
                    staging.display()
                ),
            }
        }
        _ => VfsError::Io {
            message: format!(
                "copy_file_range {} → {}: {err}",
                source_os.display(),
                dest_vpath.display()
            ),
        },
    }
}

#[cfg(target_os = "linux")]
use std::os::unix::io::AsRawFd;

#[cfg(target_os = "macos")]
fn macos_fast_copy(
    source_os: &Path,
    staging: &Path,
    dest_vpath: &VPath,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<FastCopyReport> {
    // clonefile into the staging path when possible; otherwise copyfile.
    let src_c = std::ffi::CString::new(source_os.as_os_str().as_encoded_bytes()).map_err(|_| {
        VfsError::InvalidInput {
            message: format!(
                "source path is not a valid C string: {}",
                source_os.display()
            ),
        }
    })?;
    let dst_c = std::ffi::CString::new(staging.as_os_str().as_encoded_bytes()).map_err(|_| {
        VfsError::InvalidInput {
            message: format!(
                "staging path is not a valid C string: {}",
                staging.display()
            ),
        }
    })?;

    // SAFETY: null-terminated paths we just built; clonefile creates dst.
    let rc = unsafe { libc::clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
    let (mechanism, len) = if rc == 0 {
        let len = fs::metadata(staging)
            .map(|m| m.len())
            .map_err(|err| map_io(err, staging, "stat clonefile result"))?;
        (FastCopyMechanism::CloneFile, len)
    } else {
        // Fall back to a segmented std copy (still stages then publishes).
        let len = segmented_std_copy(source_os, staging, dest_vpath, on_segment)?;
        return Ok(FastCopyReport {
            bytes_copied: len,
            mechanism: FastCopyMechanism::ReadWrite,
            proof: None,
        });
    };

    if !on_segment(FastCopyProgress { bytes_copied: len }) {
        return Err(interrupted());
    }
    Ok(FastCopyReport {
        bytes_copied: len,
        mechanism,
        proof: None,
    })
}

/// The fastest copy of a file that is not small. `opened` is the source when
/// both it and the copy are on local drives. The copy is given back open when
/// it was made through a handle that can also rename it.
#[cfg(windows)]
fn windows_platform_copy(
    opened: Option<(fs::File, fs::Metadata)>,
    source_os: &Path,
    dest_os: &Path,
    source_stays: bool,
    on_progress: &mut dyn FnMut(u64) -> bool,
) -> io::Result<(
    quickthorn_platform::native_copy::NativeCopyOutcome,
    FastCopyMechanism,
    Option<fs::File>,
)> {
    use quickthorn_platform::mapped_copy::{self, MappedCopy};
    use quickthorn_platform::native_copy::{self, NativeCopyOutcome};
    use quickthorn_platform::sparse_copy;

    if let Some((source, meta)) = opened {
        if sparse_copy::worth_it(&source, &meta) {
            if let Some(outcome) = sparse_copy::copy(&source, &meta, dest_os, on_progress)? {
                return Ok((outcome, FastCopyMechanism::AllocatedRanges, None));
            }
        } else if source_stays
            && mapped_copy::worth_it(&source, &meta)
            && on_solid_state(source_os)
            && on_solid_state(dest_os)
        {
            let mechanism = FastCopyMechanism::MappedPages;
            match mapped_copy::copy(&source, &meta, dest_os, on_progress) {
                Some(MappedCopy::Complete(copy)) => {
                    let outcome = NativeCopyOutcome::Completed { bytes: meta.len() };
                    return Ok((outcome, mechanism, Some(copy)));
                }
                Some(MappedCopy::Cancelled) => {
                    return Ok((NativeCopyOutcome::Cancelled, mechanism, None))
                }
                None => {}
            }
        }
    }
    native_copy::copy_file(source_os, dest_os, on_progress)
        .map(|outcome| (outcome, FastCopyMechanism::CopyFileEx, None))
}

/// Whether several threads may read or write at once there without making a
/// disk head jump.
#[cfg(windows)]
fn on_solid_state(path: &Path) -> bool {
    use quickthorn_platform::drives::StorageTier;
    matches!(
        crate::local::shared_drive_cache().storage_tier(path),
        StorageTier::Nvme | StorageTier::Ssd
    )
}

#[cfg(windows)]
fn windows_fast_copy(
    source_os: &Path,
    staging: &Path,
    dest_vpath: &VPath,
    source_stays: bool,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<(FastCopyReport, Option<fs::File>)> {
    use quickthorn_platform::native_copy::{is_local_drive_path, NativeCopyOutcome};

    // Small local files: the bytes cost less than `CopyFileExW`'s setup (see
    // `SMALL_FILE_READ_WRITE_MAX_BYTES`). The source is opened once and sized
    // from its handle; a larger one is closed again and handed to the
    // platform call, which costs a large copy one extra open.
    let mut opened = None;
    if is_local_drive_path(source_os) && is_local_drive_path(staging) {
        let source = fs::File::open(source_os).map_err(|err| VfsError::Io {
            message: format!("open source {}: {err}", source_os.display()),
        })?;
        let meta = source.metadata().map_err(|err| VfsError::Io {
            message: format!("stat source {}: {err}", source_os.display()),
        })?;
        let len = meta.len();
        if len <= SMALL_FILE_READ_WRITE_MAX_BYTES
            && !quickthorn_platform::locked_file::holds_more(&source, &meta)
        {
            let facts = FileFacts::of(&meta);
            return windows_read_write(
                source, len, facts, source_os, staging, dest_vpath, on_segment,
            )
            .map(|report| (report, None));
        }
        opened = Some((source, meta));
    }

    // `CopyFileExW` creates the staging file itself (fail-if-exists, so a
    // name collision is reported, never overwritten; nothing has created the
    // staging file before this point). Its progress routine reports every
    // chunk; the engine hears about one per segment — the same cadence
    // contract as every other mechanism — and a `false` answer cancels the
    // copy, whereupon the platform deletes the partial staging file.
    let mut forwarded = 0u64;
    let mut transferred = 0u64;
    let (outcome, mechanism, open) =
        windows_platform_copy(opened, source_os, staging, source_stays, &mut |total| {
            transferred = total;
            if total.saturating_sub(forwarded) < FAST_COPY_SEGMENT_BYTES {
                return true;
            }
            forwarded = total;
            on_segment(FastCopyProgress {
                bytes_copied: total,
            })
        })
        .map_err(|err| map_copy_file_ex_err(err, source_os, dest_vpath))?;

    let bytes = match outcome {
        NativeCopyOutcome::Cancelled => return Err(interrupted()),
        NativeCopyOutcome::Completed { bytes } => bytes,
    };
    // The cadence ends on the whole file (and an empty or sub-segment file
    // still gets its one tick, so the engine's Control check always runs).
    if (forwarded < transferred || transferred == 0)
        && !on_segment(FastCopyProgress {
            bytes_copied: transferred,
        })
    {
        return Err(interrupted());
    }
    // `CopyFileExW` also carries the source's attributes and last-write time
    // onto the copy — a read-only source makes a read-only staging file,
    // which publishing renames like any other and every cleanup path removes
    // through `remove_staged_file`. No fsync, as on every other path (D1).
    let report = FastCopyReport {
        bytes_copied: bytes,
        mechanism,
        proof: None,
    };
    Ok((report, open))
}

/// Copy a small, already opened source into a new staging file with one read
/// and one write ([`FastCopyMechanism::ReadWrite`]).
///
/// `create_new`, like `CopyFileExW`'s fail-if-exists: a staging-name
/// collision is an error, never an overwrite. The file is closed before the
/// one progress tick, so a cancel there leaves the caller a closed staging
/// file to remove. The last-write time and flags are carried as `CopyFileExW`
/// carries them (F3), and there is no fsync (D1).
#[cfg(windows)]
fn windows_read_write(
    mut source: fs::File,
    len: u64,
    facts: FileFacts,
    source_os: &Path,
    staging: &Path,
    dest_vpath: &VPath,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<FastCopyReport> {
    let copied = with_small_copy_buffer(len, |bytes| {
        read_sized(&mut source, len, source_os, bytes)?;
        drop(source);
        let mut staged = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(staging)
            .map_err(|err| VfsError::Io {
                message: format!(
                    "cannot stage a fast-copy for {}: {err}",
                    dest_vpath.display()
                ),
            })?;
        staged.write_all(bytes).map_err(|err| VfsError::Io {
            message: format!("write staged copy of {}: {err}", dest_vpath.display()),
        })?;
        let _ = facts.apply(&staged);
        drop(staged);
        Ok(bytes.len() as u64)
    })?;
    if !on_segment(FastCopyProgress {
        bytes_copied: copied,
    }) {
        return Err(interrupted());
    }
    Ok(FastCopyReport {
        bytes_copied: copied,
        mechanism: FastCopyMechanism::ReadWrite,
        proof: None,
    })
}

/// `CopyFileExW` failures, typed the way the Linux range copy types its own:
/// a mechanism the volume refuses is a fallback to the streaming path, not an
/// item failure; everything else is the I/O error it always was.
#[cfg(windows)]
fn map_copy_file_ex_err(err: io::Error, source_os: &Path, dest_vpath: &VPath) -> VfsError {
    const ERROR_INVALID_FUNCTION: i32 = 1;
    const ERROR_NOT_SUPPORTED: i32 = 50;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    // An EFS-encrypted source whose destination volume cannot hold it
    // encrypted: `CopyFileExW` refuses, a plain byte stream does not.
    const ERROR_ENCRYPTION_FAILED: i32 = 6000;
    match err.raw_os_error() {
        Some(
            ERROR_INVALID_FUNCTION
            | ERROR_NOT_SUPPORTED
            | ERROR_INVALID_PARAMETER
            | ERROR_ENCRYPTION_FAILED,
        ) => VfsError::FastCopyFallback {
            message: format!(
                "CopyFileExW unsupported for {} → {}: {err}",
                source_os.display(),
                dest_vpath.display()
            ),
        },
        _ => VfsError::Io {
            message: format!(
                "CopyFileExW {} → {}: {err}",
                source_os.display(),
                dest_vpath.display()
            ),
        },
    }
}

#[cfg(target_os = "macos")]
fn segmented_std_copy(
    source_os: &Path,
    staging: &Path,
    dest_vpath: &VPath,
    on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
) -> Result<u64> {
    use std::io::{Read, Write};
    let mut src = File::open(source_os).map_err(|err| map_io(err, source_os, "open source"))?;
    let facts = src
        .metadata()
        .map(|meta| FileFacts::of(&meta))
        .map_err(|err| map_io(err, source_os, "stat source"))?;
    let mut dst = facts.new_copy().open(staging).map_err(|err| VfsError::Io {
        message: format!(
            "cannot stage a fast-copy for {}: {err}",
            dest_vpath.display()
        ),
    })?;
    let mut buf = vec![0u8; (FAST_COPY_SEGMENT_BYTES as usize).min(1024 * 1024)];
    let mut copied = 0u64;
    let mut since_cb = 0u64;
    loop {
        let n = src
            .read(&mut buf)
            .map_err(|err| map_io(err, source_os, "read"))?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])
            .map_err(|err| map_io(err, staging, "write staged"))?;
        copied += n as u64;
        since_cb += n as u64;
        if since_cb >= FAST_COPY_SEGMENT_BYTES {
            since_cb = 0;
            if !on_segment(FastCopyProgress {
                bytes_copied: copied,
            }) {
                return Err(interrupted());
            }
        }
    }
    if (since_cb > 0 || copied == 0)
        && !on_segment(FastCopyProgress {
            bytes_copied: copied,
        })
    {
        return Err(interrupted());
    }
    // `write_all` on an unbuffered `File` leaves nothing in this writer's own
    // buffers, so the staged copy is complete once the loop ends. Deliberately
    // no fsync: the atomic staged rename is the guarantee, and power-loss
    // durability matches native copy tools — same as the streaming publish
    // and the Linux/macOS fast paths.
    let _ = facts.apply(&dst);
    Ok(copied)
}

fn interrupted() -> VfsError {
    // Must NOT be is_fast_copy_fallback — cancel/pause must not silently
    // restart the item on the generic path.
    VfsError::Other {
        message: "operation interrupted".to_owned(),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn map_io(err: io::Error, path: &Path, what: &str) -> VfsError {
    VfsError::Io {
        message: format!("{what} {}: {err}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::error::VfsError;
    use crate::provider::StagingTag;
    use tempfile::tempdir;

    /// F120: a private file is never open to others, not even in the staging
    /// file while its bytes arrive.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_private_file_stays_private_while_it_is_copied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().expect("tempdir");
        let (src, dst) = (dir.path().join("key"), dir.path().join("copy"));
        fs::write(&src, vec![7; 3 << 20]).expect("write src");
        fs::set_permissions(&src, fs::Permissions::from_mode(0o600)).expect("chmod");
        let mut seen = 0;
        fast_copy_local(
            &src,
            &dst,
            &VPath::parse("/copy").expect("vpath"),
            &FastCopyOptions::default(),
            &RootMutationLock::new(dir.path().to_path_buf()),
            &BoundRoot::open(dir.path()).expect("bound root"),
            &mut |_| {
                for entry in fs::read_dir(dir.path()).expect("list").flatten() {
                    let mode = entry.metadata().expect("stat").permissions().mode();
                    assert_eq!(mode & 0o777, 0o600, "{:?}", entry.file_name());
                    seen += 1;
                }
                true
            },
        )
        .expect("copy");
        assert!(seen >= 2, "the staging file was looked at");
        let mode = fs::metadata(&dst).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn staged_then_atomic_publish_leaves_complete_destination() {
        let dir = tempdir().expect("tempdir");
        let src = dir.path().join("src.bin");
        let dst = dir.path().join("dst.bin");
        fs::write(&src, b"hello-fast-copy").expect("write src");

        let dest_vpath = VPath::parse("/dst.bin").expect("vpath");
        let mut ticks = 0u32;
        let report = fast_copy_local(
            &src,
            &dst,
            &dest_vpath,
            &FastCopyOptions::default(),
            &RootMutationLock::new(dir.path().to_path_buf()),
            &BoundRoot::open(dir.path()).expect("bound root"),
            &mut |_| {
                ticks += 1;
                true
            },
        )
        .expect("fast copy");

        assert_eq!(report.bytes_copied, 15);
        assert_eq!(fs::read(&dst).expect("read dst"), b"hello-fast-copy");
        assert!(ticks >= 1, "progress callback must run at least once");
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .expect("readdir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(STAGING_PREFIX))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no staging artefact may remain after publish: {leftovers:?}"
        );
    }

    #[test]
    fn interruption_leaves_no_partial_destination() {
        let dir = tempdir().expect("tempdir");
        let src = dir.path().join("big.bin");
        let dst = dir.path().join("out.bin");
        // Larger than one tiny read so the callback can fire mid-copy on
        // platforms that segment; on reflink success the first callback
        // returning false still abandons before publish.
        let payload = vec![0xABu8; 1024 * 256];
        fs::write(&src, &payload).expect("write src");

        let dest_vpath = VPath::parse("/out.bin").expect("vpath");
        let calls = AtomicUsize::new(0);
        let err = fast_copy_local(
            &src,
            &dst,
            &dest_vpath,
            &FastCopyOptions::default(),
            &RootMutationLock::new(dir.path().to_path_buf()),
            &BoundRoot::open(dir.path()).expect("bound root"),
            &mut |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                false
            },
        )
        .expect_err("callback false must stop the copy");

        assert!(
            !err.is_fast_copy_fallback(),
            "interrupt must not look like silent fallback: {err:?}"
        );
        assert!(
            !dst.exists(),
            "destination must not be published after interrupt"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn sequential_advice_preserves_source_cursor_and_bytes() {
        use std::io::{Read, Seek, SeekFrom};

        let dir = tempdir().expect("tempdir");
        let src = dir.path().join("source.bin");
        let payload: Vec<u8> = (0..(64 * 1024 + 37))
            .map(|index| ((index * 31 + 7) % 251) as u8)
            .collect();
        fs::write(&src, &payload).expect("write source fixture");

        let mut source = File::open(&src).expect("open source fixture");
        assert_eq!(
            source.metadata().expect("stat source fixture").len(),
            payload.len() as u64
        );
        let fixture_position = (payload.len() / 3) as u64;
        source
            .seek(SeekFrom::Start(fixture_position))
            .expect("position source cursor");

        advise_sequential(&source).expect("calibration filesystem supports sequential advice");

        assert_eq!(
            source.stream_position().expect("read source cursor"),
            fixture_position,
            "advice must not move the source cursor"
        );
        source.rewind().expect("rewind source fixture");
        let mut copied = Vec::new();
        source
            .read_to_end(&mut copied)
            .expect("read advised source");
        assert_eq!(copied, payload, "advice must not alter source bytes");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_cfr_invokes_sequential_advice_before_range_copy() {
        let dir = tempdir().expect("tempdir");
        let src = dir.path().join("source.bin");
        let dst = dir.path().join("destination.bin");
        let payload: Vec<u8> = (0..(64 * 1024 + 37))
            .map(|index| ((index * 31 + 7) % 251) as u8)
            .collect();
        fs::write(&src, &payload).expect("write source fixture");
        let dest_vpath = VPath::parse("/destination.bin").expect("vpath");

        let _force_ficlone_failure = force_ficlone_failure();
        observe_linux_fast_copy_events();
        let report = fast_copy_local(
            &src,
            &dst,
            &dest_vpath,
            &FastCopyOptions::default(),
            &RootMutationLock::new(dir.path().to_path_buf()),
            &BoundRoot::open(dir.path()).expect("bound root"),
            &mut |_| true,
        )
        .expect("fast copy on the forced CFR test path");
        let events = take_linux_fast_copy_events();

        assert_eq!(report.mechanism, FastCopyMechanism::CopyFileRange);
        assert_eq!(report.bytes_copied, payload.len() as u64);
        assert_eq!(fs::read(&dst).expect("read destination"), payload);
        assert_eq!(
            events,
            vec![
                LinuxFastCopyTestEvent::SequentialAdvice,
                LinuxFastCopyTestEvent::CopyFileRange,
            ],
            "sequential advice must be invoked exactly once before range copy"
        );
        let staging_leftovers: Vec<_> = fs::read_dir(dir.path())
            .expect("read fixture directory")
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(STAGING_PREFIX)
            })
            .collect();
        assert!(
            staging_leftovers.is_empty(),
            "successful publish must leave no staging artefacts: {staging_leftovers:?}"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn throughput_smoke_large_file_reports_mechanism() {
        let dir = tempdir().expect("tempdir");
        let src = dir.path().join("big.bin");
        let dst = dir.path().join("out.bin");
        let payload = vec![0x5Au8; 64 * 1024 * 1024];
        fs::write(&src, &payload).expect("write");
        let dest_vpath = VPath::parse("/out.bin").expect("vpath");
        let t0 = std::time::Instant::now();
        let report = fast_copy_local(
            &src,
            &dst,
            &dest_vpath,
            &FastCopyOptions::default(),
            &RootMutationLock::new(dir.path().to_path_buf()),
            &BoundRoot::open(dir.path()).expect("bound root"),
            &mut |_| true,
        )
        .expect("fast copy");
        let dt = t0.elapsed();
        eprintln!(
            "fast_copy {:?} in {:?} mechanism={:?}",
            report.bytes_copied, dt, report.mechanism
        );
        assert_eq!(report.bytes_copied, payload.len() as u64);
        assert_eq!(fs::read(&dst).expect("read").len(), payload.len());
    }

    #[test]
    fn tagged_staging_is_used_when_requested() {
        let dir = tempdir().expect("tempdir");
        let src = dir.path().join("src.bin");
        fs::write(&src, b"tagged").expect("write");
        let dest_vpath = VPath::parse("/dst.bin").expect("vpath");
        let tag = StagingTag::new("job1item2").expect("tag");
        // Interrupt on first progress so we can observe the staging name.
        let staging_seen = std::sync::Mutex::new(None);
        let _ = fast_copy_local(
            &src,
            &dir.path().join("dst.bin"),
            &dest_vpath,
            &FastCopyOptions {
                staging_tag: Some(tag.clone()),
                require_proof: false,
                no_replace: false,
                direct_new_file: false,
                source_stays: false,
            },
            &RootMutationLock::new(dir.path().to_path_buf()),
            &BoundRoot::open(dir.path()).expect("bound root"),
            &mut |_| {
                if let Ok(mut slot) = staging_seen.lock() {
                    if slot.is_none() {
                        let found = fs::read_dir(dir.path())
                            .ok()
                            .into_iter()
                            .flatten()
                            .filter_map(|e| e.ok())
                            .find(|e| {
                                e.file_name()
                                    .to_string_lossy()
                                    .contains(&format!("t-{tag}."))
                            });
                        *slot = found.map(|e| e.path());
                    }
                }
                false
            },
        );
        assert!(
            staging_seen
                .lock()
                .expect("lock")
                .as_ref()
                .is_some_and(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().contains("t-job1item2."))
                        .unwrap_or(false)
                }),
            "tagged staging basename must appear while the fast copy is in flight"
        );
        // After interrupt the staging file is removed by fast_copy_local's
        // error path; a successful tagged copy must still publish cleanly.
        let dst = dir.path().join("dst.bin");
        fast_copy_local(
            &src,
            &dst,
            &dest_vpath,
            &FastCopyOptions {
                staging_tag: Some(tag),
                require_proof: false,
                no_replace: false,
                direct_new_file: false,
                source_stays: false,
            },
            &RootMutationLock::new(dir.path().to_path_buf()),
            &BoundRoot::open(dir.path()).expect("bound root"),
            &mut |_| true,
        )
        .expect("tagged fast copy");
        assert_eq!(fs::read(&dst).expect("read"), b"tagged");
    }

    #[test]
    fn cross_device_io_error_is_typed_fast_copy_fallback() {
        // map_copy_file_range_err is private; assert the public contract the
        // engine relies on: CrossDevice and FastCopyFallback are silent
        // fallback signals, while a plain Io is not.
        let cross = VfsError::CrossDevice {
            from: "/a".into(),
            to: "/b".into(),
        };
        let fallback = VfsError::FastCopyFallback {
            message: "injected".into(),
        };
        let io = VfsError::Io {
            message: "disk full".into(),
        };
        assert!(cross.is_fast_copy_fallback());
        assert!(fallback.is_fast_copy_fallback());
        assert!(!io.is_fast_copy_fallback());
    }
}

/// Which mechanism a Windows local fast copy picks by size (task 6b.2). The
/// fixtures sit exactly on either side of the cut-over constant, so a
/// boundary off by one either way fails one of them.
#[cfg(test)]
#[cfg(windows)]
mod small_file_tests {
    use super::*;
    use crate::provider::VfsProvider;
    use crate::LocalProvider;
    use tempfile::tempdir;

    fn payload(len: u64) -> Vec<u8> {
        (0..len)
            .map(|index| ((index * 31 + 7) % 251) as u8)
            .collect()
    }

    fn staging_leftovers(dir: &Path) -> Vec<std::path::PathBuf> {
        fs::read_dir(dir)
            .expect("read fixture directory")
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(STAGING_PREFIX)
            })
            .map(|entry| entry.path())
            .collect()
    }

    /// Copy a `len`-byte source through `LocalProvider::fast_copy` with the
    /// runner's no-replace options; returns the report and every progress
    /// tick.
    fn copy_of_len(len: u64) -> (FastCopyReport, Vec<u64>) {
        let dir = tempdir().expect("tempdir");
        let bytes = payload(len);
        fs::write(dir.path().join("source.bin"), &bytes).expect("write source");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let mut ticks = Vec::new();
        let report = provider
            .fast_copy(
                &VPath::parse("/source.bin").expect("vpath"),
                &VPath::parse("/copy.bin").expect("vpath"),
                FastCopyOptions {
                    no_replace: true,
                    ..FastCopyOptions::default()
                },
                &mut |progress| {
                    ticks.push(progress.bytes_copied);
                    true
                },
            )
            .expect("fast copy");
        assert_eq!(
            fs::read(dir.path().join("copy.bin")).expect("read copy"),
            bytes
        );
        assert_eq!(
            staging_leftovers(dir.path()),
            Vec::<std::path::PathBuf>::new()
        );
        (report, ticks)
    }

    /// F121: a source that changed size after it was opened is neither cut
    /// short nor read without limit.
    #[test]
    fn a_small_source_that_changed_size_goes_to_the_streaming_path() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("log.txt");
        fs::write(&path, payload(100)).expect("write source");
        let read = |len| {
            let mut source = fs::File::open(&path).expect("open");
            let mut bytes = Vec::new();
            read_sized(&mut source, len, &path, &mut bytes).map(|()| bytes)
        };
        assert_eq!(read(100).expect("unchanged"), payload(100));
        for len in [0, 99, 101] {
            let err = read(len).expect_err("size changed");
            assert!(err.is_fast_copy_fallback(), "{len}: {err:?}");
        }
    }

    /// F121: an occupied name is refused by both copy mechanisms, staged or
    /// written straight to its name, and stays as it was.
    #[test]
    fn both_mechanisms_refuse_an_occupied_name() {
        for len in [4096, SMALL_FILE_READ_WRITE_MAX_BYTES + 1] {
            for direct_new_file in [false, true] {
                let dir = tempdir().expect("tempdir");
                fs::write(dir.path().join("source.bin"), payload(len)).expect("write source");
                fs::write(dir.path().join("copy.bin"), b"mine").expect("write occupant");
                let err = LocalProvider::new(dir.path().to_path_buf())
                    .fast_copy(
                        &VPath::parse("/source.bin").expect("vpath"),
                        &VPath::parse("/copy.bin").expect("vpath"),
                        FastCopyOptions {
                            no_replace: true,
                            direct_new_file,
                            ..FastCopyOptions::default()
                        },
                        &mut |_| true,
                    )
                    .expect_err("occupied");
                assert!(matches!(err, VfsError::AlreadyExists { .. }), "{err:?}");
                let kept = fs::read(dir.path().join("copy.bin")).expect("read occupant");
                assert_eq!(kept, b"mine", "{len} direct={direct_new_file}");
                assert_eq!(
                    staging_leftovers(dir.path()),
                    Vec::<std::path::PathBuf>::new()
                );
            }
        }
    }

    /// F121: past the old 260-character Windows limit, on both mechanisms.
    #[test]
    fn a_file_past_260_characters_is_copied() {
        let dir = tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let mut folder = String::new();
        for _ in 0..3 {
            folder = format!("{folder}/{}", "d".repeat(100));
            provider
                .mkdir(&VPath::parse(&folder).expect("vpath"))
                .expect("mkdir");
        }
        for len in [4096, SMALL_FILE_READ_WRITE_MAX_BYTES + 1] {
            fs::write(dir.path().join("source.bin"), payload(len)).expect("write source");
            let copy = VPath::parse(&format!("{folder}/{len}.bin")).expect("vpath");
            provider
                .fast_copy(
                    &VPath::parse("/source.bin").expect("vpath"),
                    &copy,
                    FastCopyOptions {
                        no_replace: true,
                        ..FastCopyOptions::default()
                    },
                    &mut |_| true,
                )
                .expect("copy to a long path");
            let mut bytes = Vec::new();
            let mut reader = provider.read(&copy).expect("open copy");
            let mut chunk = vec![0; 1 << 20];
            loop {
                match reader.read(&mut chunk).expect("read copy") {
                    0 => break,
                    n => bytes.extend_from_slice(&chunk[..n]),
                }
            }
            assert_eq!(bytes, payload(len));
        }
    }

    #[test]
    fn a_file_at_the_cut_over_is_copied_by_read_write() {
        let (report, ticks) = copy_of_len(SMALL_FILE_READ_WRITE_MAX_BYTES);
        assert_eq!(report.mechanism, FastCopyMechanism::ReadWrite);
        assert_eq!(report.bytes_copied, SMALL_FILE_READ_WRITE_MAX_BYTES);
        assert_eq!(report.proof, None, "fast copy still produces no proof");
        assert_eq!(
            ticks,
            vec![SMALL_FILE_READ_WRITE_MAX_BYTES],
            "one tick, the whole file"
        );
    }

    #[test]
    fn a_file_one_byte_past_the_cut_over_is_copied_by_copyfileex() {
        let (report, _) = copy_of_len(SMALL_FILE_READ_WRITE_MAX_BYTES + 1);
        assert_eq!(report.mechanism, FastCopyMechanism::CopyFileEx);
        assert_eq!(report.bytes_copied, SMALL_FILE_READ_WRITE_MAX_BYTES + 1);
    }

    #[test]
    fn an_empty_file_is_copied_by_read_write_with_its_one_tick() {
        let (report, ticks) = copy_of_len(0);
        assert_eq!(report.mechanism, FastCopyMechanism::ReadWrite);
        assert_eq!(report.bytes_copied, 0);
        assert_eq!(ticks, vec![0], "the engine's control check still runs once");
    }

    /// A cancel answered on the read + write path's only tick publishes
    /// nothing and leaves no staging file, like a cancelled `CopyFileExW`.
    #[test]
    fn a_cancel_on_the_read_write_tick_publishes_nothing() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("source.bin"), payload(4096)).expect("write source");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let err = provider
            .fast_copy(
                &VPath::parse("/source.bin").expect("vpath"),
                &VPath::parse("/copy.bin").expect("vpath"),
                FastCopyOptions {
                    no_replace: true,
                    ..FastCopyOptions::default()
                },
                &mut |_| false,
            )
            .expect_err("a callback answering false stops the copy");
        assert!(
            matches!(&err, VfsError::Other { message } if message == "operation interrupted"),
            "got {err:?}"
        );
        assert!(!dir.path().join("copy.bin").exists());
        assert_eq!(
            staging_leftovers(dir.path()),
            Vec::<std::path::PathBuf>::new()
        );
    }

    #[test]
    fn batch_copy_open_handle_rename_proof_matches_post_close_capture() {
        let dir = tempdir().expect("tempdir");
        let src_dir = dir.path().join("src");
        let dst_dir = dir.path().join("dst");
        fs::create_dir(&src_dir).expect("mkdir src");
        fs::create_dir(&dst_dir).expect("mkdir dst");
        fs::write(src_dir.join("a.bin"), payload(4096)).expect("write src");

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let src = VPath::parse("/src/a.bin").expect("vpath");
        let dst = VPath::parse("/dst/a.bin").expect("vpath");
        let items = [crate::provider::CopyBatchItem {
            source: &src,
            dest: &dst,
            staging_tag: None,
        }];
        let mut results = provider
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
            .expect("local provider supports copy_batch");
        let report = results
            .remove(0)
            .expect("item executed")
            .expect("copy succeeded");
        let batch_proof = report.proof.expect("strong proof returned");
        let recaptured = provider
            .capture_mutation_proof(&dst)
            .expect("recapture proof");
        assert_eq!(
            batch_proof, recaptured,
            "in-handle proof captured after rename must match post-close recapture byte-for-byte"
        );
    }

    #[cfg(windows)]
    fn copy_a_to(dir: &Path, name: &str) -> Result<FastCopyReport> {
        fs::write(dir.join("a.bin"), payload(4096)).expect("write src");
        let source = VPath::parse("/a.bin").expect("vpath");
        let dest = VPath::parse(&format!("/{name}")).expect("vpath");
        let item = crate::provider::CopyBatchItem {
            source: &source,
            dest: &dest,
            staging_tag: None,
        };
        let options = CopyBatchOptions {
            no_replace: true,
            require_proof: true,
            direct_new_file: false,
        };
        LocalProvider::new(dir.to_path_buf())
            .copy_batch(&[item], options, false, &|| false)
            .expect("local provider supports copy_batch")
            .remove(0)
            .expect("item executed")
    }

    #[cfg(windows)]
    #[test]
    fn a_small_new_file_is_written_once_under_its_own_name() {
        let dir = tempdir().expect("tempdir");
        crate::local_write::observe_publish_events();
        copy_a_to(dir.path(), "copy.bin").expect("copied");
        assert_eq!(
            crate::local_write::take_publish_events(),
            vec![crate::local_write::PublishTestEvent::LockedComplete]
        );
        assert_eq!(
            fs::read(dir.path().join("copy.bin")).expect("copy"),
            payload(4096)
        );

        fs::write(dir.path().join("taken.bin"), b"mine").expect("occupant");
        assert!(matches!(
            copy_a_to(dir.path(), "taken.bin"),
            Err(VfsError::AlreadyExists { .. })
        ));
        assert_eq!(
            fs::read(dir.path().join("taken.bin")).expect("kept"),
            b"mine"
        );
    }

    /// Up to 256 KiB, and only when the bytes are all there is: the mark of a
    /// downloaded file must not get lost on the way.
    #[cfg(windows)]
    #[test]
    fn a_somewhat_larger_file_is_written_in_one_go_unless_it_carries_more() {
        let dir = tempdir().expect("tempdir");
        for name in ["plain", "marked"] {
            fs::write(dir.path().join(name), payload(200_000)).expect("source");
        }
        fs::write(dir.path().join("marked:Zone.Identifier"), b"3").expect("mark");
        fs::write(dir.path().join("large"), payload(256 * 1024 + 1)).expect("source");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let path = |name: &str| VPath::parse(&format!("/{name}")).expect("vpath");
        let copy = |name: &str| {
            let (source, dest) = (path(name), path(&format!("{name}.copy")));
            let item = crate::CopyBatchItem {
                source: &source,
                dest: &dest,
                staging_tag: None,
            };
            let opts = CopyBatchOptions {
                no_replace: true,
                require_proof: true,
                direct_new_file: false,
            };
            let mut done = provider
                .copy_batch(&[item], opts, false, &|| false)
                .expect("batch");
            done.pop().flatten().expect("attempted")
        };
        let report = copy("plain").expect("copied");
        assert_eq!(report.bytes_copied, 200_000);
        // Proved, and checked again without reading it.
        let proof = report.proof.expect("proof");
        crate::local_undo::reset_proof_io_test_counts();
        assert_eq!(
            provider.mutation_proof_matches(&path("plain.copy"), &proof),
            Ok(true)
        );
        assert_eq!(crate::local_undo::proof_io_test_counts(), (0, 0));
        assert_eq!(
            fs::read(dir.path().join("plain.copy")).expect("copy"),
            payload(200_000)
        );
        for name in ["marked", "large"] {
            assert!(
                matches!(copy(name), Err(VfsError::FastCopyFallback { .. })),
                "{name}"
            );
            assert!(!dir.path().join(format!("{name}.copy")).exists());
        }
    }

    #[cfg(windows)]
    #[test]
    fn recovery_removes_a_copy_a_power_cut_left_half_written_and_nothing_else() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let dir = tempdir().expect("tempdir");
        // HIDDEN | SYSTEM | TEMPORARY: what `create_unfinished` leaves behind
        // when Windows never got to run the self-deletion.
        let mut half = fs::OpenOptions::new();
        half.write(true)
            .create_new(true)
            .attributes(0x2 | 0x4 | 0x100);
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let tag = StagingTag::new("j1-i0").expect("tag");
        let path = |name: &str| VPath::parse(&format!("/{name}")).expect("vpath");

        half.open(dir.path().join("one")).expect("half");
        half.open(dir.path().join("two")).expect("half");
        fs::write(dir.path().join("whole"), b"whole").expect("whole");
        provider
            .discard_incomplete(&path("one"), &tag)
            .expect("discard");
        provider
            .discard_incomplete_batch(&[(&path("two"), &tag), (&path("whole"), &tag)])
            .expect("discard batch");
        assert!(!dir.path().join("one").exists());
        assert!(!dir.path().join("two").exists());
        assert_eq!(fs::read(dir.path().join("whole")).expect("kept"), b"whole");
    }

    #[cfg(windows)]
    #[test]
    fn open_handle_rename_proof_survives_delayed_close_on_ntfs() {
        let dir = tempdir().expect("tempdir");
        let src_path = dir.path().join("src.bin");
        let staging_path = dir.path().join(".quickthorn.staging.delaytest");
        let dst_path = dir.path().join("dst.bin");
        let data = payload(4096);
        fs::write(&src_path, &data).expect("write src");
        let mtime = fs::metadata(&src_path)
            .expect("meta")
            .modified()
            .expect("mtime");

        let mut staged =
            quickthorn_platform::create_staging_file(&staging_path).expect("create staging");
        staged.write_all(&data).expect("write");
        staged.set_modified(mtime).expect("set_modified");
        quickthorn_platform::rename_open_handle_no_replace(&staged, &dst_path)
            .expect("rename open handle");

        let mut hasher = crate::local_undo::file_proof_hasher();
        hasher.update(&data);
        let before_close =
            crate::local_undo::open_file_proof(hasher, &staged).expect("open_file_proof");

        // Wait past a Windows system-clock tick before closing to confirm
        // `CloseHandle` does not mutate last_write_time or change_time.
        std::thread::sleep(std::time::Duration::from_millis(35));
        drop(staged);

        let provider = LocalProvider::new(dir.path().to_path_buf());
        let after_close = provider
            .capture_mutation_proof(&VPath::parse("/dst.bin").expect("vpath"))
            .expect("post-close capture");
        assert_eq!(
            before_close, after_close,
            "CloseHandle after set_modified + FileRenameInfo must not alter proof fingerprint"
        );
    }
}
