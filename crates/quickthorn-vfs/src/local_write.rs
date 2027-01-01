//! The write side of [`LocalProvider`](crate::LocalProvider): streaming
//! handles over real files, and the staging that makes publication atomic.
//!
//! # Why staging is named, and hidden
//!
//! A rename is only atomic within one filesystem, so the temporary a write
//! stages into has to live in the **destination's own directory** — nowhere
//! else is guaranteed to be the same filesystem. On a real disk that
//! temporary is an ordinary directory entry, which collides head-on with the
//! contract's requirement that no temporary be "enumerable at a name a caller
//! could see in a listing".
//!
//! Buffering the whole file in memory would satisfy the letter of that and is
//! not an option: a file manager copies files larger than RAM. So the
//! temporary exists on disk, and the provider takes responsibility for the
//! *listing* instead: every staging file is named with [`STAGING_PREFIX`], and
//! `LocalProvider` refuses to enumerate, stat, read or otherwise resolve any
//! such name. It is not on the medium's surface as far as this VFS is
//! concerned, which is exactly what the contract asks for and what a user
//! wants — nobody needs to see half a copied file appear beside the real one.
//!
//! The price is stated rather than hidden: a staging file orphaned by a
//! **process** that died (not merely a handle — [`StagedFile::abandon`]
//! removes it, and so does `Drop`) is invisible to this VFS, so nothing can
//! find it by looking.
//!
//! # Reaping what a killed process left
//!
//! That is now recoverable, but only for a caller that said in advance it
//! might need to. A [`StagingTag`] supplied through
//! [`WriteOptions`](crate::WriteOptions) is folded into the staging name, and
//! [`discard_staged`] matches it back — so the persisted operation queue can
//! record what it is about to stage, be killed, and clean up on restart.
//!
//! The knowledge is split deliberately: this module keeps sole ownership of
//! *how* it stages, and the caller supplies the one fact this module cannot
//! have — that a particular write is no longer in flight. An untagged write
//! is unchanged and still leaves nothing findable, which is correct for every
//! caller that will survive to run its own `Drop`.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use quickthorn_platform::file_attrs::FileFacts;

use crate::error::{Result, VfsError};
use crate::local::{acquire_shared_mutation_lock, BoundRoot, MutationLock};
use crate::local_undo::is_owned_internal_path;
use crate::provider::{
    CheckVerdict, ReadSource, StagedCheck, StagingTag, WritePublication, WriteSink,
};
use crate::vpath::VPath;

#[cfg(debug_assertions)]
thread_local! {
    static POST_PUBLISH_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(debug_assertions)]
pub(crate) fn set_post_publish_test_hook(hook: Option<Box<dyn FnMut()>>) {
    POST_PUBLISH_TEST_HOOK.with(|slot| *slot.borrow_mut() = hook);
}

#[cfg(debug_assertions)]
fn run_post_publish_test_hook() {
    POST_PUBLISH_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

/// A durability-relevant step a local publish path took (test observation).
///
/// Recorded by the streaming publish and the fast-copy publish alike, so a
/// test can assert the exact sequence of steps between "content staged" and
/// "destination visible" on both paths. Neither path forces file data to
/// stable storage; a data sync reintroduced on either must be recorded here
/// (as a new variant) so the publish-durability tests catch it.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PublishTestEvent {
    /// The staged artefact was renamed onto its final name.
    Rename,
    /// A direct-new-file write completed in place without staging or rename (ADR-0197).
    DirectComplete,
    /// A copy written locked and self-deleting under its final name completed (Windows).
    #[cfg(windows)]
    LockedComplete,
}

#[cfg(test)]
thread_local! {
    static PUBLISH_TEST_EVENTS: std::cell::RefCell<Option<Vec<PublishTestEvent>>> =
        const { std::cell::RefCell::new(None) };
}

/// Start recording [`PublishTestEvent`]s on this thread.
#[cfg(test)]
pub(crate) fn observe_publish_events() {
    PUBLISH_TEST_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
}

/// Stop recording and return what was recorded since [`observe_publish_events`].
#[cfg(test)]
pub(crate) fn take_publish_events() -> Vec<PublishTestEvent> {
    PUBLISH_TEST_EVENTS.with(|events| events.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
pub(crate) fn record_publish_event(event: PublishTestEvent) {
    PUBLISH_TEST_EVENTS.with(|events| {
        if let Some(events) = events.borrow_mut().as_mut() {
            events.push(event);
        }
    });
}

/// A stat a local write or fast copy made *before* acting, to refuse a bad
/// source or destination early (test observation).
///
/// Recorded where the pre-checks run, never by the stat that types an error
/// after the real operation failed, so a test can assert which paths still
/// look before they act.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrecheckTestEvent {
    /// The copy source was stat-ed to refuse a directory.
    Source,
    /// The destination's parent was stat-ed to refuse a missing or
    /// non-directory parent.
    Parent,
    /// The destination was stat-ed to refuse a directory.
    Destination,
}

#[cfg(test)]
thread_local! {
    static PRECHECK_TEST_EVENTS: std::cell::RefCell<Option<Vec<PrecheckTestEvent>>> =
        const { std::cell::RefCell::new(None) };
}

/// Start recording [`PrecheckTestEvent`]s on this thread.
#[cfg(test)]
pub(crate) fn observe_prechecks() {
    PRECHECK_TEST_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
}

/// Stop recording and return what was recorded since [`observe_prechecks`].
#[cfg(test)]
pub(crate) fn take_prechecks() -> Vec<PrecheckTestEvent> {
    PRECHECK_TEST_EVENTS.with(|events| events.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
pub(crate) fn record_precheck(event: PrecheckTestEvent) {
    PRECHECK_TEST_EVENTS.with(|events| {
        if let Some(events) = events.borrow_mut().as_mut() {
            events.push(event);
        }
    });
}

#[cfg(test)]
thread_local! {
    static PROOF_HASHED_BYTES: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Start counting the bytes this thread's streaming writes feed a proof hasher.
#[cfg(test)]
pub(crate) fn observe_proof_hashing() {
    PROOF_HASHED_BYTES.with(|count| count.set(Some(0)));
}

/// Stop counting and return the bytes hashed since [`observe_proof_hashing`].
#[cfg(test)]
pub(crate) fn take_proof_hashed_bytes() -> u64 {
    PROOF_HASHED_BYTES.with(|count| count.take().unwrap_or(0))
}

#[cfg(test)]
fn record_proof_hashed(bytes: usize) {
    PROOF_HASHED_BYTES.with(|count| {
        if let Some(total) = count.get() {
            count.set(Some(total + bytes as u64));
        }
    });
}

/// Prefix marking a file as this provider's staging area.
///
/// Leading dot so it is hidden by the usual conventions too, and distinctive
/// enough that a real file colliding with it is not plausible. Anything
/// wearing this prefix is unreachable through [`LocalProvider`], so the name
/// is part of the contract rather than an implementation detail.
///
/// [`LocalProvider`]: crate::LocalProvider
pub(crate) const STAGING_PREFIX: &str = ".quickthorn-staging.";

/// Is `name` one of this provider's staging files?
///
/// Compared as bytes on Unix so a non-UTF-8 filename is classified without a
/// lossy conversion; `to_string_lossy` would let a name whose bytes are not
/// the prefix *render* as if it were.
pub(crate) fn is_staging_name(name: &OsStr) -> bool {
    name.as_encoded_bytes()
        .starts_with(STAGING_PREFIX.as_bytes())
}

/// Marker separating a tagged staging name from an untagged one.
///
/// An untagged name continues to be `<prefix><pid>.<counter>`, so its first
/// component after the prefix is always decimal digits. Prefixing a tag with
/// `t-` therefore puts tagged and untagged names in disjoint spaces: no tag,
/// whatever it contains, can produce a component starting `t-` that a pid
/// could also produce.
///
/// Without this, a caller tagging a write `"4711"` would produce
/// `.quickthorn-staging.4711.0`, which is indistinguishable from the untagged
/// staging file of process 4711 — and [`discard_staged`] would delete a live,
/// unrelated write.
const TAG_MARKER: &str = "t-";

/// Per-process counter making staging names unique.
///
/// Process id **and** counter: the id keeps two Quickthorn processes sharing a
/// directory apart, the counter keeps concurrent writes within one process
/// apart. Neither is a secret and neither needs to be — the name only has to
/// be unique, and `File::create_new` below turns a collision into an error
/// rather than a silent overwrite.
static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The name every artefact staged under `tag` begins with.
///
/// Ends with the `.` that terminates the tag component, which is the whole
/// reason [`StagingTag`] excludes `.` from its accepted bytes: a tag cannot
/// contain its own terminator, so this prefix matches `t-<tag>` and nothing
/// that merely starts with those characters. Without the trailing separator,
/// discarding tag `ab` would take tag `abc`'s artefact with it.
pub(crate) fn staging_prefix_for(tag: &StagingTag) -> String {
    format!("{STAGING_PREFIX}{TAG_MARKER}{tag}.")
}

/// Basename of a new staging artefact (no parent directory).
///
/// Shared with [`crate::sftp`] so remote staging uses the same tag/pid/counter
/// spelling as the local provider — required for matching
/// [`discard_incomplete`](crate::VfsProvider::discard_incomplete) contracts.
pub(crate) fn staging_basename(tag: Option<&StagingTag>) -> String {
    let n = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = process::id();
    match tag {
        Some(tag) => format!("{}{pid}.{n}", staging_prefix_for(tag)),
        None => format!("{STAGING_PREFIX}{pid}.{n}"),
    }
}

fn staging_path(parent: &Path, tag: Option<&StagingTag>) -> PathBuf {
    parent.join(staging_basename(tag))
}

/// Remove every artefact staged under `tag` beside `dest`.
///
/// Implements [`VfsProvider::discard_incomplete`] for this provider. Scans the
/// destination's parent rather than reconstructing one name, because a write
/// retried under the same tag may have staged more than once — the tag belongs
/// to the caller's *item*, not to a single attempt.
///
/// A missing parent directory is not an error: recovery replays what it
/// recorded, and what it recorded may name a directory that was itself
/// removed in the meantime.
///
/// [`VfsProvider::discard_incomplete`]: crate::VfsProvider::discard_incomplete
/// # The two uncovered branches
///
/// A destination with no parent at all, and a directory entry that fails to
/// read while the directory itself opened fine. Neither is reachable through
/// [`LocalProvider`](crate::LocalProvider): every path arriving here has been
/// resolved beneath the provider root, so it always has a parent, and the
/// second needs an entry that vanishes between `read_dir` and its own
/// `next()`. They are boundary guards, like the spent-handle arms on
/// [`StagedFile`] — answering with a typed `Ok`/`continue` rather than an
/// `unwrap` costs nothing and cannot abort a recovery pass.
pub(crate) fn discard_staged(dest: &Path, dest_vpath: &VPath, tag: &StagingTag) -> Result<()> {
    discard_unfinished(dest, dest_vpath)?;
    let Some(parent) = dest.parent() else {
        return Ok(());
    };
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        // Nothing to discard, and nothing to report: the directory holding the
        // artefact is gone, which means the artefact is too.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(VfsError::Io {
                message: format!(
                    "cannot scan {} for an incomplete write to {}: {err}",
                    parent.display(),
                    dest_vpath.display()
                ),
            })
        }
    };
    let prefix = staging_prefix_for(tag);
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            // One unreadable entry must not abort the sweep: the artefact we
            // are looking for may be the next one.
            Err(_) => continue,
        };
        if !name_has_prefix(&entry.file_name(), &prefix) {
            continue;
        }
        #[cfg(windows)]
        let removal = if entry.file_name().to_string_lossy().ends_with(".junction") {
            quickthorn_platform::links::discard_junction(&entry.path())
        } else {
            fs::remove_file(entry.path())
        };
        #[cfg(not(windows))]
        let removal = fs::remove_file(entry.path());
        match removal {
            Ok(()) => {}
            // Someone else removed it between the scan and the unlink, which
            // is the outcome we wanted anyway.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(VfsError::Io {
                    message: format!(
                        "cannot discard the incomplete write to {}: {err}",
                        dest_vpath.display()
                    ),
                })
            }
        }
    }
    Ok(())
}

/// Remove a copy that a power cut left incomplete under its final name. Any
/// other file there, finished or not ours, is kept.
pub(crate) fn discard_unfinished(dest: &Path, dest_vpath: &VPath) -> Result<()> {
    #[cfg(windows)]
    quickthorn_platform::locked_file::discard_unfinished(dest).map_err(|err| VfsError::Io {
        message: format!(
            "cannot discard the incomplete write to {}: {err}",
            dest_vpath.display()
        ),
    })?;
    let _ = (dest, dest_vpath);
    Ok(())
}

/// Remove staging artefacts for multiple tags sharing one parent directory in a
/// single `read_dir` scan instead of re-enumerating the parent per tag.
pub(crate) fn discard_staged_parent_batch(
    parent: &Path,
    entries_to_discard: &[(&VPath, &StagingTag)],
) -> Result<()> {
    if entries_to_discard.is_empty() {
        return Ok(());
    }
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            let dest_display = entries_to_discard[0].0.display();
            return Err(VfsError::Io {
                message: format!(
                    "cannot scan {} for an incomplete write to {dest_display}: {err}",
                    parent.display()
                ),
            });
        }
    };
    let tag_map: std::collections::HashMap<&str, &VPath> = entries_to_discard
        .iter()
        .map(|(vpath, tag)| (tag.as_str(), *vpath))
        .collect();
    let tag_header = format!("{STAGING_PREFIX}{TAG_MARKER}");
    let mut first_err: Option<VfsError> = None;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(VfsError::Io {
                        message: format!(
                            "cannot scan {} for incomplete writes: {err}",
                            parent.display()
                        ),
                    });
                }
                continue;
            }
        };
        let file_name = entry.file_name();
        let bytes = file_name.as_encoded_bytes();
        let Some(rest) = bytes.strip_prefix(tag_header.as_bytes()) else {
            continue;
        };
        let Some(dot) = rest.iter().position(|&b| b == b'.') else {
            continue;
        };
        let Ok(tag_str) = std::str::from_utf8(&rest[..dot]) else {
            continue;
        };
        let Some(&dest_vpath) = tag_map.get(tag_str) else {
            continue;
        };
        #[cfg(windows)]
        let removal = if file_name.to_string_lossy().ends_with(".junction") {
            quickthorn_platform::links::discard_junction(&entry.path())
        } else {
            fs::remove_file(entry.path())
        };
        #[cfg(not(windows))]
        let removal = fs::remove_file(entry.path());
        match removal {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(VfsError::Io {
                        message: format!(
                            "cannot discard the incomplete write to {}: {err}",
                            dest_vpath.display()
                        ),
                    });
                }
            }
        }
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Byte-wise prefix test, for the same reason [`is_staging_name`] is byte-wise:
/// a lossy conversion can make a name whose bytes are not the prefix *render*
/// as though it were, and this one decides whether to delete a file.
fn name_has_prefix(name: &OsStr, prefix: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        name.as_bytes().starts_with(prefix.as_bytes())
    }
    #[cfg(not(unix))]
    {
        name.to_string_lossy().starts_with(prefix)
    }
}

/// Reads a real file incrementally.
pub(crate) struct LocalReadSource {
    file: fs::File,
    offset: u64,
    proof: Option<Box<crate::local_undo::ReadProof>>,
    length_hint: Option<u64>,
    /// Kept for error messages: the caller thinks in [`VPath`]s, and an error
    /// naming a resolved OS path (possibly `\\?\`-prefixed) would be about a
    /// different string than the one it passed in.
    path: VPath,
}

impl LocalReadSource {
    pub(crate) fn new(file: fs::File, path: VPath, length_hint: Option<u64>) -> Self {
        Self {
            file,
            path,
            offset: 0,
            proof: None,
            length_hint,
        }
    }
}

impl ReadSource for LocalReadSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        let count = self.file.read(buf).map_err(|err| VfsError::Io {
            message: format!("read {}: {err}", self.path.display()),
        })?;
        self.offset += count as u64;
        if let Some(proof) = &mut self.proof {
            proof.update(&buf[..count]);
        }
        Ok(count)
    }

    fn remaining_bytes(&self) -> Option<u64> {
        let remaining = self.length_hint?.saturating_sub(self.offset);
        if remaining > 64 * 1024 {
            return Some(remaining);
        }
        self.file
            .metadata()
            .ok()
            .map(|meta| meta.len().saturating_sub(self.offset))
    }

    fn enable_mutation_proof(&mut self) {
        self.proof = crate::local_undo::ReadProof::start(&self.file).map(Box::new);
    }

    fn mutation_proof(&mut self) -> Option<crate::MutationProof> {
        self.proof.take()?.finish(&self.file, self.offset)
    }

    fn file_facts(&self) -> Option<FileFacts> {
        self.file.metadata().ok().map(|meta| FileFacts::of(&meta))
    }

    fn local_file(&self) -> Option<&fs::File> {
        Some(&self.file)
    }
}

#[cfg(windows)]
fn carry_streams(source: &fs::File, copy: &Path, dest_vpath: &VPath) -> Result<()> {
    quickthorn_platform::named_streams::copy_all(source, copy).map_err(|err| VfsError::Io {
        message: format!(
            "copying the further data of {}: {err}",
            dest_vpath.display()
        ),
    })
}

/// Accepts bytes into a staging file and publishes it by rename.
///
/// The staging file is created eagerly, at `write` rather than at `finish`, so
/// that "this directory is not writable" surfaces when the caller opens the
/// handle instead of after it has streamed a gigabyte.
pub(crate) struct StagedFile {
    /// `None` once published or abandoned, so the second of the two is a
    /// no-op rather than a double-rename or a double-unlink.
    file: Option<fs::File>,
    staging: PathBuf,
    dest: PathBuf,
    /// The caller's own spelling of the destination, for error messages.
    dest_vpath: VPath,
    /// Shared with backup and ancestor mutations; held only for the final
    /// ownership check and atomic publication.
    mutation_lock: MutationLock,
    /// Keeps the accepted Linux provider directory alive through staging,
    /// publication, and cleanup. Paths above are derived from this descriptor.
    bound_root: BoundRoot,
    /// Updated only with bytes the staging handle actually accepted. `None`
    /// when the caller did not request a proof
    /// ([`WriteOptions::require_proof`](crate::WriteOptions::require_proof)):
    /// nothing is hashed and publication reports no proof.
    proof_hasher: Option<blake3::Hasher>,
    /// [`WriteOptions::no_replace`](crate::WriteOptions::no_replace): publish
    /// with the platform's no-replace rename and report an occupant as
    /// [`VfsError::AlreadyExists`].
    no_replace: bool,
}

impl StagedFile {
    /// Create the staging file beside `dest`.
    ///
    /// `dest` must already have been resolved and its parent validated by the
    /// caller; this only opens the staging file.
    pub(crate) fn create(
        dest: PathBuf,
        dest_vpath: VPath,
        tag: Option<&StagingTag>,
        require_proof: bool,
        no_replace: bool,
        mutation_lock: MutationLock,
        bound_root: BoundRoot,
    ) -> Result<Self> {
        let parent = dest.parent().ok_or_else(|| VfsError::InvalidInput {
            message: format!(
                "cannot write to {}: it has no parent directory",
                dest_vpath.display()
            ),
        })?;
        let staging = staging_path(parent, tag);
        // `create_new`: a staging name that somehow already exists is an
        // error, never something to truncate. It would be someone else's
        // in-flight write.
        let file = fs::File::create_new(&staging).map_err(|err| VfsError::Io {
            message: format!("cannot stage a write for {}: {err}", dest_vpath.display()),
        })?;
        Ok(Self {
            file: Some(file),
            staging,
            dest,
            dest_vpath,
            mutation_lock,
            bound_root,
            proof_hasher: require_proof.then(crate::local_undo::file_proof_hasher),
            no_replace,
        })
    }

    /// Remove the staging file, reporting nothing.
    ///
    /// Infallible by contract — it runs from a `Drop` chain. A failure here
    /// leaves an orphan the module docs already account for; there is no
    /// caller left to tell, and panicking in `Drop` would turn a leaked
    /// temporary into an abort.
    fn discard(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.staging);
        }
    }
}

impl WriteSink for StagedFile {
    /// # The spent-handle branches
    ///
    /// This method and [`Self::finish`] both answer "the file slot is empty"
    /// with a typed error, and **neither branch is reachable through
    /// `WriteHandle`**: `finish` and `abandon` each consume the handle, so a
    /// caller has nothing left to call afterwards. They are boundary guards
    /// for a trait that is public, not live paths — which is why no test
    /// covers them and none should be written to. Answering with a panic or
    /// an `unwrap` instead would trade an impossible error for a possible
    /// abort.
    fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
        let file = self.file.as_mut().ok_or_else(|| VfsError::Other {
            message: format!(
                "write handle for {} used after it was completed or abandoned",
                self.dest_vpath.display()
            ),
        })?;
        // `write`, not `write_all`: a short accept is part of the contract,
        // and reporting it lets `WriteHandle` drive the retry.
        let accepted = file.write(buf).map_err(|err| VfsError::Io {
            message: format!("write {}: {err}", self.dest_vpath.display()),
        })?;
        if let Some(hasher) = self.proof_hasher.as_mut() {
            hasher.update(&buf[..accepted]);
            #[cfg(test)]
            record_proof_hashed(accepted);
        }
        Ok(accepted)
    }

    fn carry_file_facts(&mut self, facts: FileFacts) {
        if let Some(file) = &self.file {
            let _ = facts.apply(file);
        }
    }

    #[cfg(windows)]
    fn carry_streams(&mut self, source: &fs::File) -> Result<()> {
        carry_streams(source, &self.staging, &self.dest_vpath)
    }

    fn finish(&mut self) -> Result<()> {
        self.publish(false).map(|_| ())
    }

    fn finish_with_proof(&mut self) -> Result<WritePublication> {
        Ok(WritePublication {
            proof: self.publish(true)?,
        })
    }

    fn check_staged(&mut self, check: &mut StagedCheck<'_>) -> Result<CheckVerdict> {
        let file = fs::File::open(&self.staging).map_err(|err| VfsError::Io {
            message: format!(
                "cannot read staged bytes for {}: {err}",
                self.dest_vpath.display()
            ),
        })?;
        let length = file.metadata().ok().map(|meta| meta.len());
        check(&mut LocalReadSource::new(
            file,
            self.dest_vpath.clone(),
            length,
        ))
    }

    fn abandon(&mut self) {
        self.discard();
    }
}

/// Refuse to publish over a directory.
///
/// Under no-replace the directory is an occupant like any other and is
/// reported as [`VfsError::AlreadyExists`]; otherwise it keeps its historic
/// [`VfsError::IsADirectory`]. Either way it is never replaced. Shared by the
/// streaming and fast-copy publish paths.
pub(crate) fn refuse_directory_destination(
    dest: &Path,
    dest_vpath: &VPath,
    no_replace: bool,
) -> Result<()> {
    #[cfg(test)]
    record_precheck(PrecheckTestEvent::Destination);
    match fs::symlink_metadata(dest) {
        Ok(meta) if meta.is_dir() && no_replace => Err(VfsError::AlreadyExists {
            path: dest_vpath.display(),
        }),
        Ok(meta) if meta.is_dir() => Err(VfsError::IsADirectory {
            path: dest_vpath.display(),
        }),
        _ => Ok(()),
    }
}

/// Does a local write or fast copy stat before it acts?
///
/// Not on Windows under no-replace, which is how the runner copies every
/// destination its plan found free. There the operation itself refuses every
/// case the pre-checks exist for: `CopyFileExW` and the staging open fail on
/// a missing or non-directory parent and on a directory source, and the
/// no-replace `MoveFileExW` refuses any occupant — file or directory — in the
/// same step that publishes. Each pre-check is a full path walk (the F9
/// profile of `copy-engine-throughput` measured four per fast copy at
/// ≈ 246 µs per file from one thread, ≈ 701 µs from eight), so they are
/// skipped there, and a failure is typed afterwards by a stat on the error
/// path ([`parent_refusal`], [`directory_occupant`]) into the same variants
/// the pre-checks produce. Two differences remain, both between "refused"
/// and "refused": a directory at a streaming write's destination is found at
/// publish (as `AlreadyExists`, the variant a directory arriving mid-write
/// already gets) rather than at open (as `IsADirectory`) — the runner treats
/// both as occupied — and a stream into it is staged before the refusal.
///
/// A replacing publish keeps every pre-check: a replacing rename onto a
/// directory behaves differently per platform. Linux and macOS keep them as
/// well — their no-replace renames would refuse a directory too, but that
/// path was neither measured nor exercised where this was decided.
pub(crate) const fn prechecks_before_acting(no_replace: bool) -> bool {
    !(cfg!(windows) && no_replace)
}

/// After an unchecked operation failed: is `parent` missing or not a
/// directory? Answers the variant the parent pre-check would have returned,
/// naming it `display()`, or `None` when the parent is fine (or cannot be
/// inspected, which leaves the operation's own error to speak).
pub(crate) fn parent_refusal(parent: &Path, display: impl FnOnce() -> String) -> Option<VfsError> {
    match fs::metadata(parent) {
        Ok(meta) if meta.is_dir() => None,
        Ok(_) => Some(VfsError::NotADirectory { path: display() }),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            Some(VfsError::NotFound { path: display() })
        }
        Err(_) => None,
    }
}

/// After an unchecked no-replace publish failed: is a directory in the way?
/// Answers the occupant outcome [`refuse_directory_destination`] gives it
/// under no-replace.
pub(crate) fn directory_occupant(dest: &Path, dest_vpath: &VPath) -> Option<VfsError> {
    fs::symlink_metadata(dest)
        .is_ok_and(|meta| meta.is_dir())
        .then(|| VfsError::AlreadyExists {
            path: dest_vpath.display(),
        })
}

/// Map a failed exclusive direct-create (`File::create_new`) onto the same
/// VFS error variants a no-replace staged publish produces, without touching
/// any existing occupant.
pub(crate) fn map_direct_create_err(err: io::Error, dest: &Path, dest_vpath: &VPath) -> VfsError {
    if err.kind() == io::ErrorKind::AlreadyExists {
        return VfsError::AlreadyExists {
            path: dest_vpath.display(),
        };
    }
    if let Some(dir_err) = directory_occupant(dest, dest_vpath) {
        return dir_err;
    }
    VfsError::Io {
        message: format!("cannot create {}: {err}", dest_vpath.display()),
    }
}

/// Writes directly into a brand-new destination file without staging or
/// rename (ADR-0197 opt-in fast write mode).
///
/// Only constructed when `WriteOptions::direct_new_file && no_replace && !require_proof`.
/// Uses `File::create_new` so an existing occupant is refused atomically with
/// `AlreadyExists` without ever modifying or deleting it; if abandoned or
/// dropped before `finish`, removes the partial file this handle created.
pub(crate) struct DirectFile {
    /// `None` once finished or abandoned so cleanup only removes a partial
    /// file created by this handle.
    file: Option<fs::File>,
    dest: PathBuf,
    dest_vpath: VPath,
    /// Keeps the bound provider root alive across the write lifetime.
    _bound_root: BoundRoot,
}

impl DirectFile {
    pub(crate) fn create(
        dest: PathBuf,
        dest_vpath: VPath,
        mutation_lock: MutationLock,
        bound_root: BoundRoot,
    ) -> Result<Self> {
        let file = {
            let _guard = acquire_shared_mutation_lock(&mutation_lock)?;
            bound_root.revalidate()?;
            if is_owned_internal_path(&dest) {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "cannot publish {} over a private undo backup",
                        dest_vpath.display()
                    ),
                });
            }
            fs::File::create_new(&dest)
                .map_err(|err| map_direct_create_err(err, &dest, &dest_vpath))?
        };
        Ok(Self {
            file: Some(file),
            dest,
            dest_vpath,
            _bound_root: bound_root,
        })
    }

    fn discard(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.dest);
        }
    }

    fn complete(&mut self) -> Result<()> {
        let mut file = self.file.take().ok_or_else(|| VfsError::Other {
            message: format!(
                "write handle for {} completed twice",
                self.dest_vpath.display()
            ),
        })?;
        if let Err(err) = file.flush() {
            drop(file);
            let _ = fs::remove_file(&self.dest);
            return Err(VfsError::Io {
                message: format!("flushing {}: {err}", self.dest_vpath.display()),
            });
        }
        drop(file);
        #[cfg(test)]
        record_publish_event(PublishTestEvent::DirectComplete);
        Ok(())
    }
}

impl Drop for DirectFile {
    fn drop(&mut self) {
        self.discard();
    }
}

impl WriteSink for DirectFile {
    fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
        let file = self.file.as_mut().ok_or_else(|| VfsError::Other {
            message: format!(
                "write handle for {} used after it was completed or abandoned",
                self.dest_vpath.display()
            ),
        })?;
        file.write(buf).map_err(|err| VfsError::Io {
            message: format!("write {}: {err}", self.dest_vpath.display()),
        })
    }

    fn carry_file_facts(&mut self, facts: FileFacts) {
        if let Some(file) = &self.file {
            let _ = facts.apply(file);
        }
    }

    #[cfg(windows)]
    fn carry_streams(&mut self, source: &fs::File) -> Result<()> {
        carry_streams(source, &self.dest, &self.dest_vpath)
    }

    fn finish(&mut self) -> Result<()> {
        self.complete()
    }

    fn finish_with_proof(&mut self) -> Result<WritePublication> {
        self.complete()?;
        Ok(WritePublication { proof: None })
    }

    fn check_staged(&mut self, _check: &mut StagedCheck<'_>) -> Result<CheckVerdict> {
        Err(VfsError::Unsupported { op: "check_staged" })
    }

    fn abandon(&mut self) {
        self.discard();
    }
}

/// Refuse a directory destination, then publish — or, where
/// [`prechecks_before_acting`] says not to look first, publish and let the
/// no-replace rename's refusal be typed afterwards. Shared by the streaming
/// and fast-copy publish paths; the caller removes the staged file on error.
pub(crate) fn publish_unless_refused(
    staging: &Path,
    dest: &Path,
    dest_vpath: &VPath,
    no_replace: bool,
) -> Result<()> {
    if prechecks_before_acting(no_replace) {
        refuse_directory_destination(dest, dest_vpath, no_replace)?;
        return publish_rename(staging, dest, dest_vpath, no_replace);
    }
    publish_rename(staging, dest, dest_vpath, no_replace).map_err(|err| match err {
        VfsError::Io { .. } => directory_occupant(dest, dest_vpath).unwrap_or(err),
        other => other,
    })
}

/// Move a complete staged file onto its final name.
///
/// Default: `fs::rename`, which atomically replaces an existing file. Under
/// no-replace: the platform's no-replace rename (`MoveFileExW` without
/// `MOVEFILE_REPLACE_EXISTING`, `renameat2(RENAME_NOREPLACE)`,
/// `renamex_np(RENAME_EXCL)`), so the vacancy check and the publication are a
/// single step and an entry created while the bytes were flowing is reported
/// as [`VfsError::AlreadyExists`] rather than replaced. A filesystem without
/// such a rename gets [`claim_then_rename`]. The caller removes the staged
/// file on error.
pub(crate) fn publish_rename(
    staging: &Path,
    dest: &Path,
    dest_vpath: &VPath,
    no_replace: bool,
) -> Result<()> {
    let renamed = if no_replace {
        rename_or_claim(staging, dest, quickthorn_platform::rename_no_replace)
    } else {
        fs::rename(staging, dest)
    };
    renamed.map_err(|err| publish_error(&err, no_replace, dest_vpath))
}

/// `rename`, or [`claim_then_rename`] where the filesystem cannot do it.
pub(crate) fn rename_or_claim(
    staging: &Path,
    dest: &Path,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    match rename(staging, dest) {
        Err(err) if err.kind() == io::ErrorKind::Unsupported => claim_then_rename(staging, dest),
        renamed => renamed,
    }
}

/// Publish without replacing where no rename can refuse an occupied name:
/// macOS network volumes that reject `RENAME_EXCL`, Linux filesystems with
/// neither `RENAME_NOREPLACE` nor hard links (F54).
///
/// Creating a file exclusively works everywhere, so take the name with an
/// empty file first, then rename over that. An entry already there is refused
/// as `AlreadyExists` and stays unchanged.
///
/// A process killed between the two steps leaves the empty file behind.
///
/// A moved directory only looks first: on these systems renaming one never
/// replaces a file, and replaces at most an empty directory.
fn claim_then_rename(staging: &Path, dest: &Path) -> io::Result<()> {
    if fs::symlink_metadata(staging).is_ok_and(|meta| meta.is_dir()) {
        if fs::symlink_metadata(dest).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        return fs::rename(staging, dest);
    }
    drop(
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)?,
    );
    fs::rename(staging, dest).inspect_err(|_| {
        // Still our empty claim, not something written since.
        if fs::symlink_metadata(dest).is_ok_and(|meta| meta.is_file() && meta.len() == 0) {
            let _ = fs::remove_file(dest);
        }
    })
}

/// Type a failed publishing rename.
///
/// Under no-replace, an occupied destination is [`VfsError::AlreadyExists`],
/// and a filesystem that cannot refuse replacement in any way (still
/// [`io::ErrorKind::Unsupported`] after [`claim_then_rename`]) is
/// [`VfsError::no_replace_unsupported`].
fn publish_error(err: &io::Error, no_replace: bool, dest_vpath: &VPath) -> VfsError {
    match err.kind() {
        io::ErrorKind::AlreadyExists if no_replace => VfsError::AlreadyExists {
            path: dest_vpath.display(),
        },
        io::ErrorKind::Unsupported if no_replace => VfsError::no_replace_unsupported(),
        _ => VfsError::Io {
            message: format!("publishing {}: {err}", dest_vpath.display()),
        },
    }
}

impl StagedFile {
    fn publish(&mut self, with_proof: bool) -> Result<Option<crate::MutationProof>> {
        let mut file = self.file.take().ok_or_else(|| VfsError::Other {
            message: format!(
                "write handle for {} completed twice",
                self.dest_vpath.display()
            ),
        })?;
        // Flush *before* the rename: the rename is what makes the content
        // visible, so every accepted byte must have left this writer's own
        // buffers first. The guarantee is the atomic staged rename — a process
        // that dies at any point never exposes a partial file at the final
        // name. File data is deliberately not forced to stable storage: power-
        // loss durability of a just-published file matches the platform's
        // native copy tools, which do not fsync either (vfs-write "A
        // destination is never observable before it is complete"). The
        // fast-copy publish in `local_fast_copy` behaves the same.
        let flushed = file.flush().map_err(|err| VfsError::Io {
            message: format!("flushing {}: {err}", self.dest_vpath.display()),
        });
        if let Err(err) = flushed {
            drop(file);
            let _ = fs::remove_file(&self.staging);
            return Err(err);
        }

        let needs_proof = with_proof && self.proof_hasher.is_some();
        let strong_proof_before_publish =
            needs_proof && self.bound_root.strong_path_supported(&self.dest_vpath);

        {
            let _guard = match acquire_shared_mutation_lock(&self.mutation_lock) {
                Ok(guard) => guard,
                Err(err) => {
                    drop(file);
                    let _ = fs::remove_file(&self.staging);
                    return Err(err);
                }
            };
            if let Err(err) = self.bound_root.revalidate() {
                drop(file);
                let _ = fs::remove_file(&self.staging);
                return Err(err);
            }
            if is_owned_internal_path(&self.dest) {
                drop(file);
                let _ = fs::remove_file(&self.staging);
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "cannot publish {} over a private undo backup",
                        self.dest_vpath.display()
                    ),
                });
            }

            // A directory at the destination is not something a file write may
            // replace: `fs::rename` would either fail obscurely or, on some
            // platforms with an empty directory, succeed and discard it.
            if let Err(err) =
                publish_unless_refused(&self.staging, &self.dest, &self.dest_vpath, self.no_replace)
            {
                drop(file);
                let _ = fs::remove_file(&self.staging);
                return Err(err);
            }
            #[cfg(test)]
            record_publish_event(PublishTestEvent::Rename);
        }

        #[cfg(debug_assertions)]
        run_post_publish_test_hook();
        let Some(hasher) = self.proof_hasher.take() else {
            return Ok(None);
        };
        if !with_proof
            || !strong_proof_before_publish
            || !self.bound_root.strong_path_supported(&self.dest_vpath)
        {
            return Ok(None);
        }
        Ok(crate::local_undo::streamed_file_proof(
            hasher, file, &self.dest,
        ))
    }
}

#[cfg(test)]
mod publish_durability_tests {
    use super::*;
    use crate::provider::{FastCopyOptions, VfsProvider, WriteOptions};
    use crate::LocalProvider;

    fn payload() -> Vec<u8> {
        // Longer than one streaming chunk, and not a repeated byte, so a
        // truncated or reordered publish cannot compare equal.
        (0..(150 * 1024 + 11))
            .map(|index| ((index * 31 + 7) % 251) as u8)
            .collect()
    }

    fn staging_leftovers(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .expect("read fixture directory")
            .filter_map(|entry| entry.ok())
            .filter(|entry| is_staging_name(&entry.file_name()))
            .map(|entry| entry.path())
            .collect()
    }

    #[test]
    #[cfg(windows)]
    fn new_archive_member_publishes_locked_with_a_stable_proof_or_disappears() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let dest = VPath::parse("/member").expect("path");
        let path = dir.path().join("member");
        let bytes = payload();
        observe_publish_events();
        let cancelled = provider
            .try_publish_member(&dest, &bytes, &|| {
                assert!(fs::File::open(&path).is_err());
                true
            })
            .expect("locked path");
        assert!(cancelled.is_err());
        assert!(!path.exists());
        let publication = provider
            .try_publish_member(&dest, &bytes, &|| false)
            .expect("locked path")
            .expect("publish");
        assert_eq!(take_publish_events(), [PublishTestEvent::LockedComplete]);
        let proof = publication.proof.expect("proof from the handle");
        assert!(provider
            .mutation_proof_matches(&dest, &proof)
            .expect("verify"));
        assert!(provider
            .try_publish_member(&dest, b"late", &|| false)
            .is_none());
        assert_eq!(fs::read(path).expect("published bytes"), bytes);
    }

    #[test]
    #[cfg(windows)]
    fn a_cached_folder_cannot_publish_into_a_renamed_directory() {
        let dir = tempfile::tempdir().expect("root");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let target = dir.path().join("target");
        let moved = dir.path().join("moved");
        fs::create_dir(&target).expect("folder");
        let publish = |name| {
            let path = VPath::parse(name).expect("member");
            provider.try_publish_member(&path, b"content", &|| false)
        };
        publish("/target/a").expect("locked path").expect("write");
        fs::rename(&target, &moved).expect("move directory");
        fs::create_dir(&target).expect("replacement");
        let result = publish("/target/b");
        assert!(!moved.join("b").exists());
        result
            .expect("reopened replacement")
            .expect("new directory");
        assert_eq!(fs::read(target.join("b")).expect("read"), b"content");
    }

    #[test]
    fn a_completed_streaming_write_publishes_without_a_data_sync() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let dest = VPath::parse("/streamed.bin").expect("vpath");
        let payload = payload();

        observe_publish_events();
        let mut handle = provider
            .write(&dest, WriteOptions::default())
            .expect("open write");
        handle.write_all(&payload).expect("stream payload");
        handle.finish().expect("publish");
        let events = take_publish_events();

        assert_eq!(
            events,
            vec![PublishTestEvent::Rename],
            "the streaming publish must rename exactly once and force no data to disk"
        );
        assert_eq!(
            fs::read(dir.path().join("streamed.bin")).expect("read destination"),
            payload
        );
        let leftovers = staging_leftovers(dir.path());
        assert!(leftovers.is_empty(), "staging left behind: {leftovers:?}");
    }

    #[test]
    fn a_completed_fast_copy_publishes_without_a_data_sync() {
        let dir = tempfile::tempdir().expect("tempdir");
        let payload = payload();
        fs::write(dir.path().join("source.bin"), &payload).expect("write source");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let source = VPath::parse("/source.bin").expect("vpath");
        let dest = VPath::parse("/copied.bin").expect("vpath");

        observe_publish_events();
        let report = provider
            .fast_copy(&source, &dest, FastCopyOptions::default(), &mut |_| true)
            .expect("fast copy");
        let events = take_publish_events();

        assert_eq!(
            events,
            vec![PublishTestEvent::Rename],
            "the fast-copy publish must rename exactly once and force no data to disk"
        );
        assert_eq!(report.bytes_copied, payload.len() as u64);
        assert_eq!(
            fs::read(dir.path().join("copied.bin")).expect("read destination"),
            payload
        );
        let leftovers = staging_leftovers(dir.path());
        assert!(leftovers.is_empty(), "staging left behind: {leftovers:?}");
    }
}

#[cfg(test)]
mod proof_request_tests {
    use super::*;
    use crate::provider::{VfsProvider, WriteOptions};
    use crate::LocalProvider;

    fn payload() -> Vec<u8> {
        (0..(96 * 1024 + 5))
            .map(|index| ((index * 17 + 3) % 253) as u8)
            .collect()
    }

    #[test]
    fn an_unrequested_proof_is_never_hashed_or_returned() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let dest = VPath::parse("/unproved.bin").expect("vpath");
        let payload = payload();

        observe_proof_hashing();
        let mut handle = provider
            .write(&dest, WriteOptions::default())
            .expect("open write");
        handle.write_all(&payload).expect("stream payload");
        let publication = handle.finish_with_proof().expect("publish");
        let hashed = take_proof_hashed_bytes();

        assert_eq!(
            hashed, 0,
            "no proof was requested, so nothing may be hashed"
        );
        assert_eq!(publication.proof, None);
        assert_eq!(
            fs::read(dir.path().join("unproved.bin")).expect("read destination"),
            payload
        );
    }

    #[test]
    fn a_requested_proof_hashes_every_accepted_byte() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let dest = VPath::parse("/proved.bin").expect("vpath");
        let payload = payload();

        observe_proof_hashing();
        let mut handle = provider
            .write(
                &dest,
                WriteOptions {
                    require_proof: true,
                    ..WriteOptions::default()
                },
            )
            .expect("open write");
        handle.write_all(&payload).expect("stream payload");
        let publication = handle.finish_with_proof().expect("publish");
        let hashed = take_proof_hashed_bytes();

        assert_eq!(hashed, payload.len() as u64);
        assert_eq!(
            fs::read(dir.path().join("proved.bin")).expect("read destination"),
            payload
        );
        if provider.capabilities().strong_mutation_proof {
            let proof = publication
                .proof
                .expect("a requested proof on a strong-proof host");
            assert_eq!(
                proof,
                provider
                    .capture_mutation_proof(&dest)
                    .expect("capture current proof")
            );
        } else {
            assert_eq!(publication.proof, None, "no strong proofs on this host");
        }
    }
}

#[cfg(test)]
mod no_replace_mapping_tests {
    use super::*;

    fn dest() -> VPath {
        VPath::parse("/claimed.bin").expect("vpath")
    }

    fn unsupported(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[test]
    fn without_a_no_replace_rename_a_free_name_is_claimed_and_an_occupied_one_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let staging = dir.path().join("staged");
        let dest = dir.path().join("final");
        fs::write(&staging, b"mine").expect("stage");
        rename_or_claim(&staging, &dest, unsupported).expect("a free name publishes");
        assert_eq!(fs::read(&dest).expect("published"), b"mine");
        assert!(!staging.exists());

        fs::write(&staging, b"second").expect("stage again");
        let err = rename_or_claim(&staging, &dest, unsupported).expect_err("occupied");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dest).expect("occupant"), b"mine");
        assert!(staging.exists(), "the caller removes the staged file");
    }

    /// F54: `fs::rename` lets a directory replace a file on Windows, so a move
    /// must refuse in the rename itself, not by looking first.
    #[test]
    fn a_moved_directory_never_replaces_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let from = dir.path().join("folder");
        let dest = dir.path().join("taken");
        fs::create_dir(&from).expect("folder");
        fs::write(&dest, b"theirs").expect("occupant");
        for rename in [quickthorn_platform::rename_no_replace, unsupported] {
            let err = rename_or_claim(&from, &dest, rename).expect_err("occupied");
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&dest).expect("occupant"), b"theirs");
            assert!(from.is_dir());
        }
        rename_or_claim(&from, &dir.path().join("free"), unsupported).expect("a free name");
        assert!(dir.path().join("free").is_dir());
    }

    #[test]
    fn a_claim_whose_rename_fails_is_withdrawn() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("final");
        claim_then_rename(&dir.path().join("no-such-staging"), &dest).expect_err("nothing staged");
        assert!(!dest.exists(), "no empty file is left at the name");
    }

    #[test]
    fn a_platform_without_a_no_replace_primitive_maps_to_the_typed_signal() {
        let unsupported = io::Error::new(io::ErrorKind::Unsupported, "RENAME_EXCL rejected");
        let err = publish_error(&unsupported, true, &dest());
        assert!(err.is_no_replace_unsupported(), "got {err:?}");
    }

    #[test]
    fn only_a_no_replace_publish_reports_the_typed_signal() {
        let unsupported = io::Error::new(io::ErrorKind::Unsupported, "rename unsupported");
        let err = publish_error(&unsupported, false, &dest());
        assert!(matches!(err, VfsError::Io { .. }), "got {err:?}");

        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        let err = publish_error(&denied, true, &dest());
        assert!(matches!(err, VfsError::Io { .. }), "got {err:?}");

        let occupied = io::Error::from(io::ErrorKind::AlreadyExists);
        let err = publish_error(&occupied, true, &dest());
        assert!(
            matches!(&err, VfsError::AlreadyExists { path } if path == "/claimed.bin"),
            "got {err:?}"
        );
    }
}

#[cfg(test)]
mod precheck_tests {
    use super::*;
    use crate::provider::{FastCopyOptions, VfsProvider, WriteOptions};
    use crate::LocalProvider;

    fn staging_leftovers(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .expect("read fixture directory")
            .filter_map(|entry| entry.ok())
            .filter(|entry| is_staging_name(&entry.file_name()))
            .map(|entry| entry.path())
            .collect()
    }

    fn copy(provider: &LocalProvider, dest: &str, no_replace: bool) -> u64 {
        provider
            .fast_copy(
                &VPath::parse("/source.bin").expect("vpath"),
                &VPath::parse(dest).expect("vpath"),
                FastCopyOptions {
                    no_replace,
                    ..FastCopyOptions::default()
                },
                &mut |_| true,
            )
            .expect("fast copy")
            .bytes_copied
    }

    fn write(provider: &LocalProvider, dest: &str, no_replace: bool, bytes: &[u8]) {
        let mut handle = provider
            .write(
                &VPath::parse(dest).expect("vpath"),
                WriteOptions {
                    no_replace,
                    ..WriteOptions::default()
                },
            )
            .expect("open write");
        handle.write_all(bytes).expect("stream");
        handle.finish().expect("publish");
    }

    /// Under no-replace on Windows, `CopyFileExW` (or the staging open) and
    /// the no-replace rename refuse every bad case themselves, so the
    /// engine's copy looks at nothing before acting.
    #[test]
    #[cfg(windows)]
    fn a_no_replace_fast_copy_on_windows_makes_no_precheck_stat() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("source.bin"), b"precheck source").expect("source");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        observe_prechecks();
        let copied = copy(&provider, "/copied.bin", true);
        let prechecks = take_prechecks();

        assert_eq!(prechecks, Vec::new(), "no stat may precede the copy");
        assert_eq!(copied, b"precheck source".len() as u64);
        assert_eq!(
            fs::read(dir.path().join("copied.bin")).expect("read copy"),
            b"precheck source"
        );
        assert_eq!(staging_leftovers(dir.path()), Vec::<PathBuf>::new());
    }

    /// The streaming counterpart: a no-replace write on Windows opens its
    /// staging file and publishes without a stat before either.
    #[test]
    #[cfg(windows)]
    fn a_no_replace_streaming_write_on_windows_makes_no_precheck_stat() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        observe_prechecks();
        write(&provider, "/written.bin", true, b"precheck write");
        let prechecks = take_prechecks();

        assert_eq!(prechecks, Vec::new(), "no stat may precede the write");
        assert_eq!(
            fs::read(dir.path().join("written.bin")).expect("read write"),
            b"precheck write"
        );
        assert_eq!(staging_leftovers(dir.path()), Vec::<PathBuf>::new());
    }

    /// A replacing publish keeps every pre-check on every platform: a
    /// replacing rename would otherwise meet a directory at the destination
    /// with platform-specific results.
    #[test]
    fn a_replacing_fast_copy_and_write_keep_their_precheck_stats() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("source.bin"), b"precheck source").expect("source");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        if provider.capabilities().fast_copy {
            observe_prechecks();
            copy(&provider, "/copied.bin", false);
            assert_eq!(
                take_prechecks(),
                vec![
                    PrecheckTestEvent::Source,
                    PrecheckTestEvent::Parent,
                    PrecheckTestEvent::Destination,
                    PrecheckTestEvent::Destination,
                ],
                "a replacing fast copy checks source, parent, and destination at start and publish"
            );
        }

        observe_prechecks();
        write(&provider, "/written.bin", false, b"precheck write");
        assert_eq!(
            take_prechecks(),
            vec![
                PrecheckTestEvent::Parent,
                PrecheckTestEvent::Destination,
                PrecheckTestEvent::Destination,
            ],
            "a replacing write checks parent and destination at open and publish"
        );
    }

    #[test]
    fn direct_new_file_write_completes_without_staging_or_rename() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let dest = VPath::parse("/direct.bin").expect("vpath");

        observe_publish_events();
        let mut handle = provider
            .write(
                &dest,
                WriteOptions {
                    no_replace: true,
                    direct_new_file: true,
                    ..Default::default()
                },
            )
            .expect("open direct write");
        handle.write_all(b"direct payload").expect("write");
        let publication = handle.finish_with_proof().expect("finish");
        let events = take_publish_events();

        assert!(publication.proof.is_none());
        assert_eq!(events, vec![PublishTestEvent::DirectComplete]);
        assert_eq!(
            fs::read(dir.path().join("direct.bin")).expect("read"),
            b"direct payload"
        );
        assert_eq!(staging_leftovers(dir.path()), Vec::<PathBuf>::new());
    }

    #[test]
    fn direct_new_file_write_refuses_existing_file_and_cleans_up_abandoned() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("existing.bin"), b"original").expect("seed");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        let err = provider
            .write(
                &VPath::parse("/existing.bin").expect("vpath"),
                WriteOptions {
                    no_replace: true,
                    direct_new_file: true,
                    ..Default::default()
                },
            )
            .expect_err("must refuse existing file");
        assert!(matches!(err, VfsError::AlreadyExists { .. }), "{err:?}");
        assert_eq!(
            fs::read(dir.path().join("existing.bin")).expect("read existing"),
            b"original",
            "existing occupant must remain untouched"
        );

        let abandoned = VPath::parse("/abandoned.bin").expect("vpath");
        let mut handle = provider
            .write(
                &abandoned,
                WriteOptions {
                    no_replace: true,
                    direct_new_file: true,
                    ..Default::default()
                },
            )
            .expect("open");
        handle.write_all(b"partial").expect("write");
        drop(handle);
        assert!(
            !dir.path().join("abandoned.bin").exists(),
            "dropping an unfinished direct write must remove its partial file"
        );
    }

    #[test]
    fn direct_new_file_still_stages_overwrites_and_proof_writes() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("target.bin"), b"before").expect("seed");
        let provider = LocalProvider::new(dir.path().to_path_buf());

        observe_publish_events();
        let mut handle = provider
            .write(
                &VPath::parse("/target.bin").expect("vpath"),
                WriteOptions {
                    no_replace: false,
                    direct_new_file: true,
                    ..Default::default()
                },
            )
            .expect("open overwrite");
        handle.write_all(b"after").expect("write");
        handle.finish().expect("finish");
        assert_eq!(
            take_publish_events(),
            vec![PublishTestEvent::Rename],
            "overwrites must always stay staged and atomic even when direct_new_file is set"
        );
        assert_eq!(fs::read(dir.path().join("target.bin")).unwrap(), b"after");

        observe_publish_events();
        let mut handle = provider
            .write(
                &VPath::parse("/proved.bin").expect("vpath"),
                WriteOptions {
                    no_replace: true,
                    require_proof: true,
                    direct_new_file: true,
                    ..Default::default()
                },
            )
            .expect("open proved");
        handle.write_all(b"proved").expect("write");
        let publication = handle.finish_with_proof().expect("finish");
        assert_eq!(
            publication.proof.is_some(),
            provider.capabilities().strong_mutation_proof
        );
        assert_eq!(
            take_publish_events(),
            vec![PublishTestEvent::Rename],
            "proof-requiring writes must stay staged"
        );
    }

    #[test]
    fn direct_new_file_fast_copy_copies_directly_and_refuses_occupant() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("src.bin"), b"small direct copy").expect("seed src");
        fs::write(dir.path().join("taken.bin"), b"keep me").expect("seed taken");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        if !provider.capabilities().fast_copy {
            return;
        }

        observe_publish_events();
        let report = provider
            .fast_copy(
                &VPath::parse("/src.bin").expect("vpath"),
                &VPath::parse("/dst.bin").expect("vpath"),
                FastCopyOptions {
                    no_replace: true,
                    direct_new_file: true,
                    ..Default::default()
                },
                &mut |_| true,
            )
            .expect("direct fast_copy");
        assert_eq!(report.bytes_copied, b"small direct copy".len() as u64);
        assert!(report.proof.is_none());
        assert_eq!(
            take_publish_events(),
            vec![PublishTestEvent::DirectComplete]
        );
        assert_eq!(
            fs::read(dir.path().join("dst.bin")).expect("read dst"),
            b"small direct copy"
        );

        let err = provider
            .fast_copy(
                &VPath::parse("/src.bin").expect("vpath"),
                &VPath::parse("/taken.bin").expect("vpath"),
                FastCopyOptions {
                    no_replace: true,
                    direct_new_file: true,
                    ..Default::default()
                },
                &mut |_| true,
            )
            .expect_err("must refuse existing file");
        assert!(matches!(err, VfsError::AlreadyExists { .. }), "{err:?}");
        assert_eq!(
            fs::read(dir.path().join("taken.bin")).expect("read taken"),
            b"keep me"
        );

        // Overwrite with direct_new_file: true MUST still stage and rename!
        observe_publish_events();
        provider
            .fast_copy(
                &VPath::parse("/src.bin").expect("vpath"),
                &VPath::parse("/taken.bin").expect("vpath"),
                FastCopyOptions {
                    no_replace: false,
                    direct_new_file: true,
                    ..Default::default()
                },
                &mut |_| true,
            )
            .expect("overwrite fast_copy");
        assert_eq!(take_publish_events(), vec![PublishTestEvent::Rename]);
        assert_eq!(
            fs::read(dir.path().join("taken.bin")).expect("read overwritten"),
            b"small direct copy"
        );
    }
}

#[cfg(windows)]
#[test]
fn link_contract_recovery_discards_only_tagged_junctions() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("tree");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("child"), b"keep").unwrap();
    let tag = StagingTag::new("recover-link").unwrap();
    let stage = dir
        .path()
        .join(format!("{}.junction", staging_basename(Some(&tag))));
    quickthorn_platform::dir_link::create_windows_junction(&stage, &target, false).unwrap();
    let dest = dir.path().join("link");
    let path = VPath::parse("/link").unwrap();
    discard_staged(&dest, &path, &StagingTag::new("another").unwrap()).unwrap();
    assert!(stage.exists());
    discard_staged(&dest, &path, &tag).unwrap();
    assert!(fs::symlink_metadata(&stage).is_err());
    assert_eq!(fs::read(target.join("child")).unwrap(), b"keep");
    fs::create_dir(&stage).unwrap();
    discard_staged(&dest, &path, &tag).unwrap();
    assert!(!stage.exists());
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("unrelated"), b"keep").unwrap();
    assert!(discard_staged(&dest, &path, &tag).is_err());
    assert!(stage.is_dir());
}
