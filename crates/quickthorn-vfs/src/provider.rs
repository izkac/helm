//! [`VfsProvider`] trait and supporting types (ARCHITECTURE §5.2).

use std::path::PathBuf;
#[cfg(feature = "soak-diag")]
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use quickthorn_platform::file_attrs::FileFacts;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Maximum number of watch events buffered in a [`WatchStream`] channel.
///
/// F77: an unbounded `mpsc` retained every undrained event for the life of a
/// storm (~linear RSS). This cap is well above a normal debounce window
/// (50ms) and the `WATCH_MAX_BATCH_AGE` backstop (400ms) at typical rates, but
/// hard-bounds memory under producer overrun. Overflow sets a flag; the next
/// receive drains the backlog and yields a synthetic [`WatchEventKind::Rescan`].
pub const WATCH_CHANNEL_CAPACITY: usize = 4096;

use crate::error::{Result, VfsError};
use crate::vpath::VPath;

/// Return [`VfsError::Unsupported`] for an unimplemented operation.
///
/// Prefer this helper (or trait defaults) over `unimplemented!` / panic.
pub fn unsupported<T>(op: &'static str) -> Result<T> {
    Err(VfsError::Unsupported { op })
}

/// Where a provider-owned recovery attempt is right now — provider-agnostic
/// mirror of `crate::sftp_conn::RetryStage`, so [`VfsProvider::recovery_attempt`]
/// does not tie every implementor to SFTP's internal type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderRecoveryStage {
    /// A connect attempt is in flight right now.
    Reconnecting,
    /// Between attempts, waiting out a backoff delay.
    Waiting,
}

/// Bounded, read-only reference to a live retry a specific provider is
/// running right now. See [`VfsProvider::recovery_attempt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderRecoveryRef {
    /// Provider-scoped attempt id — never compared against another
    /// provider's attempt ids (mirrors `RetryAttemptId`'s own doc comment).
    pub attempt_id: u64,
    pub generation: u64,
    pub stage: ProviderRecoveryStage,
    pub next_retry_in: Option<std::time::Duration>,
}

/// [`VfsProvider::stop_recovery_attempt`]'s real result — provider-agnostic
/// mirror of `crate::sftp_conn::StopRetryOutcome`, so a caller sees the
/// attempt's actual settled outcome rather than a bare `bool` (task 4.1,
/// closes the filed "Stop reports true after success" finding). See that
/// type's own doc comment for the race this replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderRecoveryOutcome {
    /// The attempt was genuinely live and is now stopped.
    Stopped,
    /// The attempt had already reconnected before this call reached it.
    AlreadyReconnected,
    /// The attempt had already exhausted its retry schedule before this
    /// call reached it.
    AlreadyExhausted,
    /// An earlier call already stopped this attempt.
    AlreadyStopped,
    /// `attempt_id` names no attempt this provider recognizes right now.
    UnknownOrStale,
}

/// What a provider actually supports. Callers branch on this, not on type.
///
/// # A flag is an obligation, not a hint
///
/// Every flag is a two-way promise about the provider that reported it. For
/// path-addressed operations, [`VfsProvider::capabilities_at`] is the
/// authoritative report; [`VfsProvider::capabilities`] is the same report for
/// ordinary single-backend providers and a conservative summary for routers.
///
/// - **`true`** means the operation is implemented **and honours the contract
///   documented on [`VfsProvider`]** — not that a method body exists. A
///   provider whose `mkdir` succeeds onto an existing path, or whose `write`
///   publishes before completion, must not report the flag. "Implemented but
///   subtly different" is the failure this whole layer exists to prevent, and
///   it is indistinguishable from a lie at the call site.
/// - **`false`** obliges the operation to return [`VfsError::Unsupported`]
///   having changed nothing. A caller can then tell "this provider cannot do
///   this" from "this attempt failed" without parsing an error message — the
///   difference between greying out a command and showing an error dialog.
///
/// The default trait method bodies satisfy the `false` half for free; the
/// `true` half is what the shared conformance suite exists to check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub create_symlink: bool,
    pub create_hardlink: bool,
    pub create_junction: bool,
    pub list: bool,
    pub metadata: bool,
    /// Strict node metadata, with no following target-kind lookup.
    pub metadata_no_follow: bool,
    pub read: bool,
    /// Bounded regular-file read that refuses a final link or special file.
    pub read_bounded_no_follow: bool,
    pub write: bool,
    pub mkdir: bool,
    pub delete: bool,
    pub rename: bool,
    pub watch: bool,
    /// Whether [`VfsProvider::write`] publishes atomically — a destination is
    /// never observable at its final name before its content is complete
    /// (see the atomic-publish section on [`VfsProvider`]).
    ///
    /// Meaningless unless `write` is also `true`. A provider that can write
    /// but cannot make that promise reports `write: true, atomic_publish:
    /// false`, and callers degrade **visibly** — warn, or refuse — rather
    /// than assuming a guarantee the medium does not offer. Assuming
    /// atomicity universally is what leaves a truncated file wearing the name
    /// of a good one.
    pub atomic_publish: bool,
    /// Whether writes can stream back staged bytes before atomic publication.
    pub staged_readback: bool,
    /// Whether [`VfsProvider::fast_copy`] is implemented and honours its
    /// staged-then-atomic-publish contract.
    ///
    /// Meaningless unless `write` (and usually `atomic_publish`) is also
    /// `true`: fast copy reuses the same staging artefact path as streaming
    /// writes. Default `false` — providers that do not implement the hook
    /// stay unaffected; the engine negotiates the generic chunk loop.
    pub fast_copy: bool,
    /// Whether this provider can capture strong entry mutation proofs and
    /// perform a proof check plus delete as one indivisible provider call.
    pub strong_mutation_proof: bool,
    /// Whether this provider can keep overwritten entries in private storage
    /// addressed by an exact journal-owned [`UndoBackupTag`].
    pub undo_backup: bool,
    /// Whether [`VfsProvider::set_attributes`] supports updating modification
    /// and access timestamps (`mtime` / `atime`).
    pub set_mtime: bool,
    /// Whether [`VfsProvider::set_attributes`] supports updating Windows file
    /// attribute flags (`read_only`, `hidden`, `archive`).
    pub set_windows_attrs: bool,
    /// Whether [`VfsProvider::set_attributes`] supports updating POSIX mode
    /// bits (`posix_mode`).
    pub set_posix_mode: bool,
}

/// Tri-state attribute patch for [`VfsProvider::set_attributes`].
///
/// Every field is optional: `None` leaves the existing attribute untouched, and
/// `Some(value)` updates it. Requesting any field whose corresponding
/// [`Capabilities`] flag is `false` MUST fail with [`VfsError::Unsupported`]
/// before any other requested attribute is modified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SetAttributesRequest {
    /// Modification time in Unix epoch seconds.
    pub mtime: Option<i64>,
    /// Access time in Unix epoch seconds.
    pub atime: Option<i64>,
    /// Windows read-only attribute flag.
    pub read_only: Option<bool>,
    /// Windows hidden attribute flag.
    pub hidden: Option<bool>,
    /// Windows archive attribute flag.
    pub archive: Option<bool>,
    /// POSIX permission and special mode bits (`0o0000..=0o7777`).
    pub posix_mode: Option<u32>,
}

impl SetAttributesRequest {
    /// Maximum valid POSIX mode bitmask (`rwxrwxrwx` plus setuid/setgid/sticky).
    pub const MAX_POSIX_MODE: u32 = 0o7777;

    /// True when no attribute change is requested.
    pub const fn is_empty(&self) -> bool {
        self.mtime.is_none()
            && self.atime.is_none()
            && self.read_only.is_none()
            && self.hidden.is_none()
            && self.archive.is_none()
            && self.posix_mode.is_none()
    }

    /// True when either `mtime` or `atime` is requested.
    pub const fn requests_times(&self) -> bool {
        self.mtime.is_some() || self.atime.is_some()
    }

    /// True when any Windows attribute flag (`read_only`, `hidden`, `archive`) is requested.
    pub const fn requests_windows_attrs(&self) -> bool {
        self.read_only.is_some() || self.hidden.is_some() || self.archive.is_some()
    }

    /// True when `posix_mode` is requested.
    pub const fn requests_posix_mode(&self) -> bool {
        self.posix_mode.is_some()
    }

    /// Enforce capability honesty and input bounds before any mutation runs.
    ///
    /// # Errors
    ///
    /// - [`VfsError::Unsupported`] (`op: "set_attributes"`) when the provider
    ///   supports none of the attribute families or lacks the flag for any
    ///   requested field.
    /// - [`VfsError::InvalidInput`] when `posix_mode` exceeds `0o7777`.
    pub fn validate_against(&self, caps: Capabilities) -> Result<()> {
        if !caps.set_mtime && !caps.set_windows_attrs && !caps.set_posix_mode {
            return unsupported("set_attributes");
        }
        if self.requests_times() && !caps.set_mtime {
            return unsupported("set_attributes");
        }
        if self.requests_windows_attrs() && !caps.set_windows_attrs {
            return unsupported("set_attributes");
        }
        if self.requests_posix_mode() && !caps.set_posix_mode {
            return unsupported("set_attributes");
        }
        if let Some(mode) = self.posix_mode {
            if mode > Self::MAX_POSIX_MODE {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "POSIX mode {mode:#o} exceeds maximum allowed {:#o}",
                        Self::MAX_POSIX_MODE
                    ),
                });
            }
        }
        Ok(())
    }
}

/// Options for [`VfsProvider::list`].
#[derive(Debug, Clone, Default)]
pub struct ListOptions {
    /// Most helper threads the provider may use for this one listing:
    /// `None` is the provider's own default, `Some(0)` lists on the calling
    /// thread. A caller that already lists directories side by side (a
    /// recursive find) passes what it has left over, so nested pools never
    /// add up to more threads than the machine has. Providers that list
    /// without helper threads ignore it.
    pub max_workers: Option<usize>,
    /// Cancel this caller while it waits on a shared archive index.
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Advisory hint that the caller only consumes directories and directory
    /// symlinks (e.g. folder tree). Providers may skip ordinary files before
    /// allocating filenames; callers must still filter non-directory entries
    /// from providers that ignore this hint.
    pub dirs_only: bool,
}

/// Lightweight single-directory summary returned by [`VfsProvider::summarize_dir`],
/// letting space-usage walks sum ordinary file bytes without allocating file
/// names or full `DirEntry` values.
#[derive(Debug, Clone)]
pub struct DirSummary {
    pub own_bytes: u64,
    pub child_dirs: Vec<crate::name::VfsName>,
    pub excluded: Vec<crate::name::VfsName>,
    pub read_error: bool,
}

/// A caller-chosen label for whatever a provider stages during one write.
///
/// Opaque to the provider except as a lookup key: a provider that stages
/// incorporates it into the artefact it creates, so that
/// [`VfsProvider::discard_incomplete`] can find that artefact again knowing
/// only the destination and the tag. A provider that does not stage ignores
/// it.
///
/// # Why this is validated rather than sanitized
///
/// The tag reaches a real filename in [`LocalProvider`](crate::LocalProvider).
/// Sanitizing — stripping separators, replacing what does not fit — would map
/// two distinct tags onto one artefact name, and `discard_incomplete` would
/// then remove a write it was never given. Two in-flight items would be one
/// bug apart from deleting each other's staging file.
///
/// So the accepted set is small, and anything outside it is refused at
/// construction: 1 to [`Self::MAX_LEN`] bytes of ASCII letters, digits, `-`
/// and `_`. Crucially `.` is **excluded**, which is what lets a provider join
/// the tag into a dotted name and match it back by an unambiguous prefix — a
/// tag can never contain the separator that ends it, so `t-ab` cannot be
/// mistaken for a prefix of `t-abc`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StagingTag(String);

impl StagingTag {
    /// Longest accepted tag, in bytes.
    ///
    /// Generous for the identifiers a queue generates, and short enough that
    /// tag plus prefix plus the provider's own uniqueness suffix stays well
    /// inside every platform's per-component name limit — the shortest of
    /// which is 255 bytes.
    pub const MAX_LEN: usize = 64;

    /// Build a tag, refusing anything that could not survive being part of a
    /// filename unambiguously.
    ///
    /// # Errors
    ///
    /// [`VfsError::InvalidInput`] — empty, longer than [`Self::MAX_LEN`], or
    /// containing a byte outside `[A-Za-z0-9_-]`. The message names the rule
    /// rather than restating the input, because the input is frequently a
    /// generated identifier that tells a reader nothing.
    pub fn new(tag: impl Into<String>) -> Result<Self> {
        let tag = tag.into();
        if tag.is_empty() {
            return Err(VfsError::InvalidInput {
                message: "a staging tag must not be empty".to_owned(),
            });
        }
        if tag.len() > Self::MAX_LEN {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "a staging tag must be at most {} bytes, got {}",
                    Self::MAX_LEN,
                    tag.len()
                ),
            });
        }
        if let Some(bad) = tag
            .bytes()
            .find(|b| !(b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_'))
        {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "a staging tag accepts only ASCII letters, digits, '-' and '_'; \
                     found byte {bad:#04x}"
                ),
            });
        }
        Ok(Self(tag))
    }

    /// The tag as it was accepted.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for StagingTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A bounded, provider-defined token describing one entry state.
///
/// Callers may persist and return this value, but must not interpret it. The
/// small scheme field lets a provider change how it produces the fixed-size
/// token without accepting old tokens under new rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MutationProof {
    scheme: u8,
    token: [u8; 16],
}

/// Result of an atomic proof check plus conditional delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardedDeleteOutcome {
    /// The proof matched and the entry was deleted.
    Deleted,
    /// The proof did not match current state and the exact entry was restored
    /// to its public path unchanged.
    Stale,
}

/// Result of an atomic identity check plus no-overwrite relocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardedRelocationOutcome {
    Relocated,
    /// The entry at the source path is not the recorded entry.
    Stale,
}

/// Result of replacing a still-matching published result with one exact
/// journal-owned backup inside a single provider operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardedBackupRestoreOutcome {
    Restored,
    /// The public result no longer matches the proof recorded at publication.
    Stale,
    /// The exact `(path, tag)` backup is not available for restoration.
    BackupMissing,
}

impl MutationProof {
    /// Provider token size in bytes. This fixed bound keeps journal records
    /// independent of file or directory size.
    pub const TOKEN_LEN: usize = 16;

    /// Build a provider proof from its scheme and opaque token.
    pub const fn new(scheme: u8, token: [u8; Self::TOKEN_LEN]) -> Self {
        Self { scheme, token }
    }

    /// Scheme selected by the provider that created this proof.
    pub const fn scheme(&self) -> u8 {
        self.scheme
    }
}

/// Journal-owned key for one private undo backup.
///
/// The exact accepted text is persisted. Invalid text is refused both here
/// and during deserialization; it is never rewritten into another tag.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UndoBackupTag(String);

impl UndoBackupTag {
    /// Longest accepted tag, in bytes.
    pub const MAX_LEN: usize = 64;

    /// Build an exact backup tag.
    ///
    /// # Errors
    ///
    /// [`VfsError::InvalidInput`] when the tag is empty, too long, or contains
    /// anything outside ASCII letters, digits, `-`, and `_`.
    pub fn new(tag: impl Into<String>) -> Result<Self> {
        let tag = tag.into();
        if tag.is_empty() {
            return Err(VfsError::InvalidInput {
                message: "an undo backup tag must not be empty".to_owned(),
            });
        }
        if tag.len() > Self::MAX_LEN {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "an undo backup tag must be at most {} bytes, got {}",
                    Self::MAX_LEN,
                    tag.len()
                ),
            });
        }
        if let Some(bad) = tag
            .bytes()
            .find(|b| !(b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_'))
        {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "an undo backup tag accepts only ASCII letters, digits, '-' and '_'; \
                     found byte {bad:#04x}"
                ),
            });
        }
        Ok(Self(tag))
    }

    /// The exact validated tag text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for UndoBackupTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for UndoBackupTag {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for UndoBackupTag {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let tag = String::deserialize(deserializer)?;
        Self::new(tag).map_err(serde::de::Error::custom)
    }
}

/// Options for [`VfsProvider::write`].
///
/// `write` is create-or-replace with atomic publish (see
/// [`VfsProvider::write`]), and the two knobs one might reach for — appending,
/// and mutating in place — are *incompatible* with staging content and
/// publishing it under the final name. Neither is silently the default: when a
/// caller genuinely needs in-place semantics it arrives here as an explicit
/// opt-in, and providers that cannot offer it say so, rather than every write
/// quietly changing behaviour.
#[derive(Debug, Clone, Default)]
pub struct WriteOptions {
    /// Label the provider attaches to whatever it stages for this write, so
    /// that [`VfsProvider::discard_incomplete`] can find it again.
    ///
    /// `None` — the default — writes exactly as before and leaves nothing
    /// findable. That is correct for every caller that will still be alive to
    /// clean up after itself: a dropped [`WriteHandle`] abandons its own
    /// staging artefact, and so does an unwinding panic.
    ///
    /// It is **not** correct for a caller that may be killed outright, because
    /// a provider that hides its staging from its own surface (as
    /// [`LocalProvider`](crate::LocalProvider) must, to keep half-written
    /// content out of listings) leaves an artefact nothing in the system can
    /// then observe: not the caller, which cannot list it, and not the
    /// provider, which cannot distinguish a dead process's leftovers from a
    /// live one's work in progress. Supplying a tag — and recording it
    /// durably *before* the write begins — is what makes that case
    /// recoverable.
    pub staging_tag: Option<StagingTag>,
    /// The caller will consume [`WritePublication::proof`] from
    /// [`WriteHandle::finish_with_proof`].
    ///
    /// `false` — the default — lets a provider skip deriving a proof while
    /// bytes flow (for [`LocalProvider`](crate::LocalProvider), hashing every
    /// accepted byte), in which case the publication carries `proof: None`.
    /// A provider may still return one. `true` asks for exactly today's
    /// proof-producing publication; it never makes a provider claim a proof it
    /// cannot derive. Mirrors [`FastCopyOptions::require_proof`].
    pub require_proof: bool,
    /// Publication must not replace an entry already at the destination.
    ///
    /// `false` — the default — publishes exactly as before: an existing file
    /// at the destination is replaced atomically. `true` makes the provider
    /// check for an occupant *at the moment of publication*, in the same step
    /// as publishing wherever the platform allows it (a no-replace rename),
    /// so an entry created while the bytes were flowing is never silently
    /// replaced. When the destination is occupied the provider does not
    /// publish, leaves the occupant untouched, removes its staged artefact
    /// and returns [`VfsError::AlreadyExists`](crate::VfsError::AlreadyExists);
    /// a caller that needs the occupant's kind or size reads its metadata.
    ///
    /// The check is deliberately **not** made when the handle is opened: the
    /// point of the option is to replace a pre-copy existence probe, not to
    /// add one. Mirrors [`FastCopyOptions::no_replace`].
    pub no_replace: bool,
    /// Opt-in fast write mode (ADR-0197): create brand-new destinations
    /// directly via exclusive creation (`create_new`) without a hidden
    /// `.quickthorn-staging.*` file, rename, or per-file undo proof.
    ///
    /// Providers ONLY honor this when `no_replace` is `true` and
    /// `require_proof` is `false`. Overwriting an existing file
    /// (`no_replace == false`) ALWAYS uses atomic staged publication.
    pub direct_new_file: bool,
}

/// Options for [`VfsProvider::fast_copy`].
///
/// Mirrors [`WriteOptions`] so the fast path can attach the same
/// [`StagingTag`] the streaming write path uses — crash recovery via
/// [`VfsProvider::discard_incomplete`] stays identical on both paths.
#[derive(Debug, Clone, Default)]
pub struct FastCopyOptions {
    /// Label attached to the staged artefact for this copy; see
    /// [`WriteOptions::staging_tag`].
    pub staging_tag: Option<StagingTag>,
    /// The caller needs a strong proof derived as part of publication.
    /// Providers that cannot produce one must request generic fallback before
    /// changing `dest`.
    pub require_proof: bool,
    /// Publication must not replace an entry already at `dest`; an occupied
    /// destination at publish time yields
    /// [`VfsError::AlreadyExists`](crate::VfsError::AlreadyExists) with the
    /// occupant untouched and the staged copy removed. See
    /// [`WriteOptions::no_replace`].
    pub no_replace: bool,
    /// Opt-in fast write mode (ADR-0197): copy brand-new destinations directly
    /// via exclusive creation without a hidden `.quickthorn-staging.*` file or
    /// rename. Only honored when `no_replace` is `true` and `require_proof` is
    /// `false`; overwrites ALWAYS stay staged and atomic.
    pub direct_new_file: bool,
    /// The caller will not delete the source once the copy is made. Only then
    /// may a large copy be complete while gigabytes of it are still in memory:
    /// after a power cut the source is what is left.
    pub source_stays: bool,
}

/// Cumulative progress after one bounded segment of a [`VfsProvider::fast_copy`].
///
/// One file pair inside a [`VfsProvider::copy_batch`] slice.
/// One verified staged copy entry passed to [`VerifiedCopyBeforePublish`]:
/// `(item_index, bytes_copied, sha256_digest)`.
pub type VerifiedCopyEntry = (usize, u64, [u8; 32]);

/// Pre-publication checkpoint callback for [`VfsProvider::copy_batch_verified`].
pub type VerifiedCopyBeforePublish<'a> = &'a mut dyn FnMut(&[VerifiedCopyEntry]) -> Result<()>;

#[derive(Debug, Clone, Copy)]
pub struct CopyBatchItem<'a> {
    pub source: &'a VPath,
    pub dest: &'a VPath,
    pub staging_tag: Option<&'a StagingTag>,
}

/// Options shared across every item in a [`VfsProvider::copy_batch`] slice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CopyBatchOptions {
    pub no_replace: bool,
    pub require_proof: bool,
    pub direct_new_file: bool,
}

/// The engine checks pause/cancel between segments; this is the value handed
/// to the `on_segment` callback so progress events keep their cadence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastCopyProgress {
    /// Bytes written into the staged artefact so far.
    pub bytes_copied: u64,
}

/// Platform mechanism that performed a fast copy (soak / measurement notes).
///
/// Concrete providers fill this in when they implement the hook; the trait
/// default never succeeds, so it never produces a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastCopyMechanism {
    /// Provider has not named a platform mechanism yet.
    Unspecified,
    /// Linux `copy_file_range(2)` (or equivalent userspace-segmented loop).
    CopyFileRange,
    /// Same-filesystem reflink / `FICLONE` / CoW clone.
    Reflink,
    /// macOS `clonefile(2)` / `copyfile`.
    CloneFile,
    /// Windows `CopyFileExW`.
    CopyFileEx,
    /// Windows: only the parts of a sparse file that hold data were read and
    /// written; its gaps are gaps in the copy too.
    AllocatedRanges,
    /// Windows: a large file on local solid-state drives, read straight into
    /// the memory pages of its copy by several threads.
    MappedPages,
    /// A plain read of the source and write of the staged artefact, with no
    /// platform copy call: Windows local-drive files small enough that
    /// `CopyFileExW`'s per-call cost outweighs moving the bytes (see
    /// `SMALL_FILE_READ_WRITE_MAX_BYTES` in the local provider). Carries
    /// neither the source's attributes nor its last-write time, like any
    /// streamed copy.
    ReadWrite,
}

/// Outcome of a successful [`VfsProvider::fast_copy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastCopyReport {
    /// Total bytes published to the destination.
    pub bytes_copied: u64,
    /// Which platform path produced the copy.
    pub mechanism: FastCopyMechanism,
    /// Proof derived while publishing, when the fast path can produce one
    /// without rereading the destination.
    ///
    /// `None` means a destructive undo is unavailable. Callers must not force
    /// a second destination read merely to fill this field.
    pub proof: Option<MutationProof>,
}

/// Result of publishing a streamed write.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WritePublication {
    /// Proof derived from bytes already accepted by the sink, when available.
    ///
    /// `None` means a destructive undo is unavailable. Callers must not reread
    /// the published destination merely to obtain one.
    pub proof: Option<MutationProof>,
}

/// Options for [`VfsProvider::rename`].
///
/// Exists so that "replace whatever is there" is a **decision the caller
/// states**, resolved inside the provider. The alternative —
/// `metadata`-then-`rename` — is a check-then-act race, and the thing lost in
/// the window is a user's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenameOptions {
    /// Replace an existing non-directory destination instead of refusing it.
    ///
    /// Default `false`: the destination is left alone and the call returns
    /// [`VfsError::AlreadyExists`]. A directory destination is never replaced
    /// even when this is `true` — see [`VfsProvider::rename`] for the full
    /// rationale, including why Quickthorn does not inherit POSIX's silent
    /// clobbering.
    pub overwrite: bool,
}

/// Undo facts a provider can return as part of a successful rename.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RenamePublication {
    /// Stable entry identity, when this provider can preserve one.
    pub identity: Option<String>,
    /// Result proof produced without a second full read, when available.
    pub proof: Option<MutationProof>,
}

/// One file pair inside a [`VfsProvider::rename_batch`] slice.
#[derive(Debug, Clone, Copy)]
pub struct RenameBatchItem<'a> {
    pub source: &'a VPath,
    pub dest: &'a VPath,
}

/// Options shared across every item in a [`VfsProvider::rename_batch`] slice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenameBatchOptions {
    pub no_replace: bool,
    pub capture_identity: bool,
}

/// Outcome of one successful rename inside [`VfsProvider::rename_batch`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RenameBatchReport {
    /// Stable entry identity captured before renaming, when available.
    pub identity: Option<String>,
}

/// Delete semantics for [`VfsProvider::delete`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeleteMode {
    /// Remove only an empty real directory. Never unlink a file or symlink.
    EmptyDirectory,
    /// Delete a single node (non-recursive).
    #[default]
    Single,
    /// Delete a directory tree recursively.
    Recursive,
}

/// What a symlink's target resolves to, when known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    File,
    Dir,
}

/// The kind of node a [`Metadata`] / [`DirEntry`] represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    File,
    Dir,
    /// `target: None` means missing, unresolved, or deliberately unprobed by
    /// [`VfsProvider::metadata_no_follow`].
    Symlink {
        target: Option<TargetKind>,
    },
}

/// Provider-scoped object identity, stable across rename and distinct for a
/// replacement object. Never derive this from a path, size, or modification
/// time alone. Providers without that guarantee report `None` instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectIdentity(pub [u64; 4]);

/// Entry flags available from the provider's existing metadata sample.
/// Each flag is `None` when the provider cannot determine it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntryAttributes {
    /// Whether the entry has the read-only attribute or lacks all write bits.
    pub readonly: Option<bool>,
    /// Whether the entry has the Windows system attribute.
    pub system: Option<bool>,
    /// Whether the entry is a regular file with at least one execute bit.
    pub executable: Option<bool>,
}

impl EntryAttributes {
    pub(crate) fn from_posix_mode(mode: u32, is_file: bool) -> Self {
        Self {
            readonly: Some(mode & 0o222 == 0),
            system: None,
            executable: Some(is_file && mode & 0o111 != 0),
        }
    }
}

/// Special entry classification reported by providers with non-filesystem
/// object types (such as Git revision trees).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntrySpecial {
    /// A Git submodule (gitlink, mode `160000`) pinned to a recorded commit OID.
    /// Non-enterable and unreadable as a regular file.
    GitSubmodule { commit: String },
    /// A Git LFS pointer file stored as a text pointer blob in Git.
    GitLfsPointer {
        /// Referenced SHA-256 object ID when parsed from the pointer.
        oid: Option<String>,
        /// Referenced payload size in bytes when parsed from the pointer.
        size: Option<u64>,
    },
}

/// Optional provider-specific metadata carried off the hot [`Metadata`] layout
/// so ordinary filesystem listings pay no heap allocation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MetadataExtras {
    /// Provider-scoped content identity (for example, a Git object ID).
    pub content_identity: Option<String>,
    /// POSIX mode bits reported by the provider (e.g. `0o100644`, `0o100755`,
    /// `0o120000`, `0o040000`, `0o160000`).
    pub posix_mode: Option<u32>,
    /// Explicit non-ordinary entry marker (submodule or Git LFS pointer).
    pub special: Option<EntrySpecial>,
}

/// Metadata for a VFS node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata {
    /// Identity of the node itself (not a symlink target), sampled with this
    /// metadata by the provider's listing/watch worker.
    pub object_identity: Option<ObjectIdentity>,
    pub file_type: FileType,
    pub is_hidden: bool,
    /// Flags the provider can report without another lookup.
    pub attributes: EntryAttributes,
    pub size: u64,
    /// Unix epoch seconds; `None` when unknown.
    pub mtime: Option<i64>,
    /// Optional provider-specific extras (content identity, POSIX mode,
    /// submodule/LFS markers). `None` for ordinary filesystem entries.
    pub extras: Option<Box<MetadataExtras>>,
}

impl Metadata {
    /// True only for [`FileType::Dir`]. A symlink pointing at a directory is
    /// deliberately NOT `is_dir()` — callers that care about symlink-to-dir
    /// must match on `file_type` explicitly.
    pub fn is_dir(&self) -> bool {
        matches!(self.file_type, FileType::Dir)
    }

    /// True for any [`FileType::Symlink`], resolved or broken.
    pub fn is_symlink(&self) -> bool {
        matches!(self.file_type, FileType::Symlink { .. })
    }

    /// Provider-scoped content identity (e.g. Git object ID), when known.
    pub fn content_identity(&self) -> Option<&str> {
        self.extras
            .as_deref()
            .and_then(|extras| extras.content_identity.as_deref())
    }

    /// POSIX mode bits reported by the provider, when known.
    pub fn posix_mode(&self) -> Option<u32> {
        self.extras.as_deref().and_then(|extras| extras.posix_mode)
    }

    /// Explicit non-ordinary entry marker (submodule or LFS pointer), if any.
    pub fn special(&self) -> Option<&EntrySpecial> {
        self.extras
            .as_deref()
            .and_then(|extras| extras.special.as_ref())
    }

    /// True when this entry represents a non-enterable Git submodule.
    pub fn is_submodule(&self) -> bool {
        matches!(self.special(), Some(EntrySpecial::GitSubmodule { .. }))
    }

    /// True when this entry represents a Git LFS pointer file.
    pub fn is_lfs_pointer(&self) -> bool {
        matches!(self.special(), Some(EntrySpecial::GitLfsPointer { .. }))
    }
}

/// One entry yielded by a directory listing stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: crate::name::VfsName,
    pub metadata: Metadata,
}

type ChunkFiller = Box<dyn FnMut(&mut Vec<Result<DirEntry>>) -> bool + Send>;

enum StreamInner {
    Single(Box<dyn Iterator<Item = Result<DirEntry>> + Send>),
    Chunked {
        iter: Box<dyn Iterator<Item = Vec<Result<DirEntry>>> + Send>,
        current: std::vec::IntoIter<Result<DirEntry>>,
    },
    ChunkFiller {
        filler: ChunkFiller,
        current: std::vec::IntoIter<Result<DirEntry>>,
    },
}

/// Streaming directory listing.
///
/// Phase 0 backs this with an in-memory iterator. True async streaming lands later.
pub struct ListingStream {
    inner: StreamInner,
    routed: crate::mount::RoutedPaths,
}

impl std::fmt::Debug for ListingStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListingStream").finish_non_exhaustive()
    }
}

impl ListingStream {
    /// Let errors raised from here on name `logical`, the full path a mount
    /// shortened to `relative` for this provider.
    pub(crate) fn routed_as(mut self, relative: VPath, logical: &VPath) -> Self {
        self.routed.push(relative, logical);
        self
    }

    /// Build a stream from an already-materialized entry list.
    pub fn from_entries(entries: Vec<DirEntry>) -> Self {
        Self {
            routed: Default::default(),
            inner: StreamInner::Single(Box::new(entries.into_iter().map(Ok))),
        }
    }

    /// Build a stream from precomputed fallible results.
    pub fn from_results(results: Vec<Result<DirEntry>>) -> Self {
        Self {
            routed: Default::default(),
            inner: StreamInner::Single(Box::new(results.into_iter())),
        }
    }

    /// Build a stream from a lazy iterator, without materializing it first.
    ///
    /// Prefer this over [`Self::from_entries`]/[`Self::from_results`] when
    /// entries come from an inherently lazy source (e.g. `std::fs::ReadDir`)
    /// that a provider wants to stream incrementally rather than collect
    /// upfront.
    ///
    /// This is an inherent constructor, not `std::iter::FromIterator` — the
    /// item type is already `Result<DirEntry>` (no fallible-collect wrapper
    /// needed) and it carries an extra `Send + 'static` bound that
    /// `FromIterator::from_iter` can't express.
    #[allow(clippy::should_implement_trait)]
    pub fn from_iter<I>(iter: I) -> Self
    where
        I: Iterator<Item = Result<DirEntry>> + Send + 'static,
    {
        Self {
            routed: Default::default(),
            inner: StreamInner::Single(Box::new(iter)),
        }
    }

    /// Build a stream backed by pre-batched chunks (e.g. Windows
    /// `BulkDirReader`, where a single kernel query already yields hundreds of
    /// entries in memory). Consumers may either iterate item-by-item via
    /// [`Iterator`] or drain whole chunks via [`Self::next_chunk`] to amortize
    /// cross-thread channel traffic.
    pub fn from_chunks<I>(iter: I) -> Self
    where
        I: Iterator<Item = Vec<Result<DirEntry>>> + Send + 'static,
    {
        Self {
            routed: Default::default(),
            inner: StreamInner::Chunked {
                iter: Box::new(iter),
                current: Vec::new().into_iter(),
            },
        }
    }

    /// Build a chunked stream that fills caller-supplied reusable buffers in
    /// place, eliminating per-chunk `Vec` allocation churn on large listings.
    pub fn from_chunk_filler<F>(filler: F) -> Self
    where
        F: FnMut(&mut Vec<Result<DirEntry>>) -> bool + Send + 'static,
    {
        Self {
            routed: Default::default(),
            inner: StreamInner::ChunkFiller {
                filler: Box::new(filler),
                current: Vec::new().into_iter(),
            },
        }
    }

    /// Whether this stream yields pre-batched chunks from [`Self::next_chunk`].
    pub fn is_chunked(&self) -> bool {
        matches!(
            self.inner,
            StreamInner::Chunked { .. } | StreamInner::ChunkFiller { .. }
        )
    }

    /// Pull the next available chunk of items into `out` without issuing more
    /// than one underlying batch step. Returns `false` once the stream ends.
    pub fn next_chunk(&mut self, out: &mut Vec<Result<DirEntry>>) -> bool {
        let start = out.len();
        let more = self.pull_chunk(out);
        if !self.routed.is_empty() {
            for item in &mut out[start..] {
                if let Err(error) = item {
                    *error = self.routed.error(error.clone());
                }
            }
        }
        more
    }

    fn pull_chunk(&mut self, out: &mut Vec<Result<DirEntry>>) -> bool {
        match &mut self.inner {
            StreamInner::Single(iter) => match iter.next() {
                Some(item) => {
                    out.push(item);
                    true
                }
                None => false,
            },
            StreamInner::Chunked { iter, current } => {
                if current.len() > 0 {
                    out.extend(current.by_ref());
                    return true;
                }
                for chunk in iter.by_ref() {
                    if !chunk.is_empty() {
                        if out.is_empty() {
                            *out = chunk;
                        } else {
                            out.extend(chunk);
                        }
                        return true;
                    }
                }
                false
            }
            StreamInner::ChunkFiller { filler, current } => {
                if current.len() > 0 {
                    out.extend(current.by_ref());
                    return true;
                }
                filler(out)
            }
        }
    }
}

impl Iterator for ListingStream {
    type Item = Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let item = match &mut self.inner {
            StreamInner::Single(iter) => iter.next(),
            StreamInner::Chunked { iter, current } => loop {
                if let Some(item) = current.next() {
                    break Some(item);
                }
                let next_chunk = iter.next()?;
                *current = next_chunk.into_iter();
            },
            StreamInner::ChunkFiller { filler, current } => loop {
                if let Some(item) = current.next() {
                    break Some(item);
                }
                let mut next_chunk = Vec::new();
                if !filler(&mut next_chunk) {
                    return None;
                }
                *current = next_chunk.into_iter();
            },
        };
        item.map(|item| item.map_err(|error| self.routed.error(error)))
    }

    /// Forwarded from the wrapped iterator rather than left at `Iterator`'s
    /// default `(0, None)`.
    ///
    /// Without this, EVERY stream — including the `Vec`-backed ones from
    /// [`Self::from_entries`]/[`Self::from_results`], which know their exact
    /// remaining count — claimed to know nothing about what was left, so a
    /// consumer sizing work off the lower bound (e.g. reserving capacity)
    /// silently got the pessimal answer. Note this is a correctness fix for
    /// consumers that only OPTIMIZE on `size_hint`; it can never become a
    /// batching *strategy*, because a genuinely lazy source (`std::fs::ReadDir`
    /// behind [`Self::from_iter`]) still legitimately reports `(0, None)`.
    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.inner {
            StreamInner::Single(iter) => iter.size_hint(),
            StreamInner::Chunked { current, .. } | StreamInner::ChunkFiller { current, .. } => {
                (current.len(), None)
            }
        }
    }
}

/// Provider-supplied byte sink behind a [`WriteHandle`].
///
/// Providers implement this; callers only ever hold the [`WriteHandle`] that
/// wraps it. It is deliberately plain and synchronous — `VfsProvider` is a
/// sync, object-safe trait and the engine owns the threads (ADR-0005) — so an
/// in-memory staging buffer and a real temp-file-plus-rename satisfy it
/// equally.
///
/// The lifecycle is: accept bytes, then either **publish**
/// ([`Self::finish`] or [`Self::finish_with_proof`]) or **discard**
/// ([`Self::abandon`]). A sink dropped without an explicit publish is
/// discarded, which is what makes an interrupted copy safe by default.
pub trait WriteSink: Send {
    /// Accept up to `buf.len()` bytes and report how many were taken.
    ///
    /// A **short accept is not an error**: a sink may take fewer bytes than
    /// offered (a bounded internal buffer, an injected fault) and the caller
    /// re-offers the remainder. It MUST take at least one byte from a
    /// non-empty `buf` or return an error — a zero-length accept would let
    /// [`WriteHandle::write_all`] spin forever — and MUST NOT report more
    /// than it was offered. [`WriteHandle::write`] enforces both, so a
    /// misbehaving sink yields a typed error rather than a hang or a panic.
    ///
    /// Returning an error is **terminal for publication**: the handle poisons
    /// itself and will refuse to `finish`, then abandon. A sink therefore does
    /// not have to defend its own staging area against a caller that failed
    /// mid-file and asked to publish anyway.
    fn write_chunk(&mut self, buf: &[u8]) -> Result<usize>;

    /// Give the staged file its source's modified time and flags, after the
    /// last byte and before publication. Best effort: a sink that cannot does
    /// nothing, as a copy without them is still a copy.
    fn carry_file_facts(&mut self, _facts: FileFacts) {}

    /// Give the staged file whatever `source` holds besides its bytes, time and
    /// flags, before [`Self::carry_file_facts`]: on Windows its named streams.
    /// Unlike the facts this is data, so losing it is an error; a sink on a
    /// medium without room for it does nothing.
    fn carry_streams(&mut self, _source: &std::fs::File) -> Result<()> {
        Ok(())
    }

    /// Publish every byte accepted so far, atomically, at the destination.
    ///
    /// On success the destination is observable with exactly those bytes. On
    /// failure the destination MUST be left exactly as it was — the handle
    /// calls [`Self::abandon`] afterwards, so a sink need not unwind twice.
    fn finish(&mut self) -> Result<()>;

    /// Publish and return any proof derived during the write itself.
    ///
    /// The default keeps existing sinks source-compatible: it calls
    /// [`Self::finish`] and reports no proof.
    fn finish_with_proof(&mut self) -> Result<WritePublication> {
        self.finish()?;
        Ok(WritePublication::default())
    }

    /// Run the check once with a reader over the staged bytes, without
    /// publishing. Release the reader before returning so the staging file
    /// can be published or removed.
    fn check_staged(&mut self, _check: &mut StagedCheck<'_>) -> Result<CheckVerdict> {
        unsupported("staged_readback")
    }

    /// Discard everything accepted so far without publishing anything.
    ///
    /// MUST leave no artefact any provider operation can observe — not at the
    /// destination and not under a temporary name a listing would show.
    /// Infallible on purpose: it runs from `Drop`, where there is nobody left
    /// to hand an error to.
    fn abandon(&mut self);
}

/// Decision made by a check over the staged bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckVerdict {
    Match,
    Mismatch,
}

/// Outcome of checking a staged write and, on a match, publishing it.
#[derive(Debug)]
pub enum CheckedWrite {
    Published(WritePublication),
    Mismatch,
}

/// Distinguishes failure to check a staged write from failure to publish it.
#[derive(Debug, thiserror::Error)]
pub enum CheckedWriteError {
    #[error("staged read-back failed: {0}")]
    Readback(#[source] VfsError),
    #[error(transparent)]
    Publication(VfsError),
}

/// Check over a chunk reader positioned at the start of the staged data.
pub type StagedCheck<'a> = dyn FnMut(&mut dyn ReadSource) -> Result<CheckVerdict> + 'a;

/// Provider-supplied byte source behind a [`ReadHandle`].
///
/// The read-side counterpart of [`WriteSink`]; see that trait for why this
/// shape is sync and object-safe.
pub trait ReadSource: Send {
    /// Fill up to `buf.len()` bytes and report how many were read.
    ///
    /// `Ok(0)` means end of stream and nothing else — a source with more
    /// bytes to come MUST NOT return `Ok(0)`. MUST NOT report more than
    /// `buf.len()`; [`ReadHandle::read`] enforces that.
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize>;

    /// Exact bytes left when the provider can know this without a payload read.
    fn remaining_bytes(&self) -> Option<u64> {
        None
    }

    /// Request a proof of the entry from the bytes and identity of this read.
    fn enable_mutation_proof(&mut self) {}

    /// Return the proof from a complete read, if the provider could derive one.
    fn mutation_proof(&mut self) -> Option<MutationProof> {
        None
    }

    /// The modified time and flags a copy of this file should carry, where the
    /// open source can say.
    fn file_facts(&self) -> Option<FileFacts> {
        None
    }

    /// The open file behind this read, where it is one on this computer.
    fn local_file(&self) -> Option<&std::fs::File> {
        None
    }
}

/// A cancellation check that may run on an archive indexing worker.
pub type ReadCancellation = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// Streaming read handle returned by [`VfsProvider::read`].
///
/// Yields bytes incrementally so a copy is interruptible mid-file and can
/// report progress — neither of which a whole-file call can express.
///
/// Renamed from Phase 0's `AsyncReadHandle`: that was an empty placeholder,
/// and the `Async` prefix contradicts ADR-0005 (the provider trait is
/// synchronous and the engine owns threading). Nothing consumed the old name.
pub struct ReadHandle {
    source: Box<dyn ReadSource>,
    routed: crate::mount::RoutedPaths,
}

impl std::fmt::Debug for ReadHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadHandle").finish_non_exhaustive()
    }
}

impl ReadHandle {
    /// Wrap a provider-supplied [`ReadSource`].
    pub fn new(source: Box<dyn ReadSource>) -> Self {
        Self {
            source,
            routed: Default::default(),
        }
    }

    /// Let errors raised from here on name `logical`, the full path a mount
    /// shortened to `relative` for this provider.
    pub(crate) fn routed_as(mut self, relative: VPath, logical: &VPath) -> Self {
        self.routed.push(relative, logical);
        self
    }

    /// Read the next chunk into `buf`, returning how many bytes were read.
    /// `Ok(0)` means end of stream.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        let capacity = buf.len();
        let read = self
            .source
            .read_chunk(buf)
            .map_err(|error| self.routed.error(error))?;
        if read > capacity {
            return Err(VfsError::Other {
                message: format!(
                    "read source reported {read} bytes into a {capacity}-byte buffer: \
                     a source must never report more than it was given"
                ),
            });
        }
        Ok(read)
    }

    /// Exact bytes left when known by this reader.
    pub fn remaining_bytes(&self) -> Option<u64> {
        self.source.remaining_bytes()
    }

    /// Start collecting a mutation proof as bytes are read.
    pub fn enable_mutation_proof(&mut self) {
        self.source.enable_mutation_proof();
    }

    /// Finish the proof for this complete read.
    pub fn mutation_proof(&mut self) -> Option<MutationProof> {
        self.source.mutation_proof()
    }

    /// See [`ReadSource::file_facts`].
    pub fn file_facts(&self) -> Option<FileFacts> {
        self.source.file_facts()
    }

    /// Drain the handle to end of stream.
    ///
    /// Convenience for tests and small files; the streaming [`Self::read`] is
    /// what the operation engine uses, because this one materialises the
    /// whole file in memory.
    pub fn read_to_end(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8 * 1024];
        loop {
            let read = self.read(&mut buf)?;
            if read == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..read]);
        }
    }
}

impl ReadSource for ReadHandle {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.read(buf)
    }

    fn remaining_bytes(&self) -> Option<u64> {
        ReadHandle::remaining_bytes(self)
    }

    fn enable_mutation_proof(&mut self) {
        ReadHandle::enable_mutation_proof(self);
    }

    fn mutation_proof(&mut self) -> Option<MutationProof> {
        ReadHandle::mutation_proof(self)
    }

    fn file_facts(&self) -> Option<FileFacts> {
        ReadHandle::file_facts(self)
    }

    fn local_file(&self) -> Option<&std::fs::File> {
        self.source.local_file()
    }
}

/// Streaming write handle returned by [`VfsProvider::write`].
///
/// Accepts bytes incrementally and publishes them at the destination **only**
/// when [`Self::finish`] succeeds. Dropping the handle without finishing —
/// including by `?` unwinding out of a copy loop — abandons the write, and
/// the destination keeps whatever it had before. So does a handle whose
/// [`Self::write`] failed: that one can never publish again (see
/// [`Self::finish`]).
///
/// Renamed from Phase 0's `AsyncWriteHandle`; see [`ReadHandle`] for why.
pub struct WriteHandle {
    sink: Box<dyn WriteSink>,
    routed: crate::mount::RoutedPaths,
    /// True once [`Self::finish`] published successfully, which is the only
    /// case in which `Drop` must NOT abandon.
    published: bool,
    /// True once any [`Self::write`] returned an error. Such a handle can no
    /// longer publish — see [`Self::finish`].
    ///
    /// Enforced here rather than in each [`WriteSink`] so that a new provider
    /// inherits the guarantee instead of having to remember it: every caller
    /// goes through this wrapper, so there is no way for a sink to publish a
    /// half-written file behind its back.
    poisoned: bool,
}

impl std::fmt::Debug for WriteHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriteHandle").finish_non_exhaustive()
    }
}

impl WriteHandle {
    /// Wrap a provider-supplied [`WriteSink`].
    pub fn new(sink: Box<dyn WriteSink>) -> Self {
        Self {
            sink,
            routed: Default::default(),
            published: false,
            poisoned: false,
        }
    }

    /// Let errors raised from here on name `logical`, the full path a mount
    /// shortened to `relative` for this provider.
    pub(crate) fn routed_as(mut self, relative: VPath, logical: &VPath) -> Self {
        self.routed.push(relative, logical);
        self
    }

    /// The error a poisoned handle answers [`Self::finish`] with.
    ///
    /// Deliberately distinct text from any "this handle is spent" message a
    /// provider produces for a handle already completed or abandoned: those
    /// say the caller used a corpse, this one says the caller tried to publish
    /// a file it knows is incomplete.
    fn poisoned_error() -> VfsError {
        VfsError::Other {
            message: "write handle cannot publish after a failed chunk: the content it staged \
                      is incomplete, so the destination keeps what it had"
                .to_owned(),
        }
    }

    /// Offer `buf` and report how many bytes were accepted.
    ///
    /// The count may be **less than** `buf.len()` without that being an
    /// error; the caller re-offers the remainder (or uses [`Self::write_all`],
    /// which does that for it). A caller that ignores the count silently
    /// drops data, which is why the count is the return value rather than a
    /// field somewhere.
    ///
    /// **Any error returned here poisons the handle**: [`Self::finish`] will
    /// refuse afterwards, whether the error came from the sink or from the
    /// protocol check below. A short accept is not an error and does not
    /// poison anything.
    pub fn write(&mut self, buf: &[u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let accepted = match self.sink.write_chunk(buf) {
            Ok(accepted) => accepted,
            Err(err) => {
                self.poisoned = true;
                return Err(self.routed.error(err));
            }
        };
        if accepted == 0 || accepted > buf.len() {
            // A sink that miscounts has told us nothing usable about how much
            // of `buf` actually landed, so what it staged is no more
            // publishable than after an outright failure.
            self.poisoned = true;
            return Err(VfsError::Other {
                message: format!(
                    "write sink accepted {accepted} of {} offered bytes: a sink must accept \
                     at least one byte and never more than it was offered",
                    buf.len()
                ),
            });
        }
        Ok(accepted)
    }

    /// Offer `buf` repeatedly until every byte has been accepted.
    pub fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        let mut rest = buf;
        while !rest.is_empty() {
            let accepted = self.write(rest)?;
            rest = &rest[accepted..];
        }
        Ok(())
    }

    /// See [`WriteSink::carry_file_facts`].
    pub fn carry_file_facts(&mut self, facts: FileFacts) {
        self.sink.carry_file_facts(facts);
    }

    /// Make the staged file a full copy of the one read to its end from
    /// `source`: its named streams, modified time and flags. Call it after the
    /// last byte and before publication.
    pub fn carry_rest(&mut self, source: &ReadHandle) -> Result<()> {
        if let Some(file) = source.source.local_file() {
            self.sink.carry_streams(file)?;
        }
        if let Some(facts) = source.file_facts() {
            self.sink.carry_file_facts(facts);
        }
        Ok(())
    }

    /// Publish the accepted bytes atomically at the destination.
    ///
    /// This is the explicit completion step: only a successful `finish` makes
    /// the destination observable. On failure the handle abandons on the way
    /// out, so the destination is left exactly as it was.
    ///
    /// # After a failed chunk
    ///
    /// Refused, without consulting the sink at all, and the write is abandoned
    /// on the way out. Once [`Self::write`] has returned an error the handle
    /// holds an arbitrary prefix of what the caller meant to write, and
    /// publishing a prefix over an existing file is precisely the truncation
    /// the atomic-publish contract forbids — "a failed write leaves the
    /// previous content intact" is not a promise a caller can waive by calling
    /// `finish` anyway. A caller that genuinely wants the bytes that landed
    /// writes them to a path it names itself.
    pub fn finish(self) -> Result<()> {
        self.finish_with_proof().map(|_| ())
    }

    /// Publish the accepted bytes and return a proof when the sink derived one
    /// while bytes flowed through it.
    pub fn finish_with_proof(mut self) -> Result<WritePublication> {
        if self.poisoned {
            // Returning here drops `self` with `published` still false, so
            // `Drop` abandons the sink: no staging slot is left behind.
            return Err(Self::poisoned_error());
        }
        let published = self.sink.finish_with_proof();
        self.published = published.is_ok();
        published.map_err(|error| self.routed.error(error))
    }

    /// Read the staged bytes in chunks and publish only after a match.
    ///
    /// The check must propagate read errors and return a match only after
    /// checking the complete stream. A mismatch or error abandons staging.
    /// A match uses the same publication path and proof as
    /// [`Self::finish_with_proof`].
    pub fn finish_after_check(
        self,
        check: impl FnMut(&mut dyn ReadSource) -> Result<CheckVerdict>,
    ) -> std::result::Result<CheckedWrite, CheckedWriteError> {
        self.finish_after_check_before_publish(check, || Ok(()))
    }

    /// Run `before_publish` after read-back has completed successfully and
    /// before the destination is changed. The caller can take an overwrite
    /// backup here without touching the occupant on mismatch or read error.
    pub fn finish_after_check_before_publish(
        mut self,
        mut check: impl FnMut(&mut dyn ReadSource) -> Result<CheckVerdict>,
        before_publish: impl FnOnce() -> Result<()>,
    ) -> std::result::Result<CheckedWrite, CheckedWriteError> {
        if self.poisoned {
            return Err(CheckedWriteError::Publication(Self::poisoned_error()));
        }
        match self
            .sink
            .check_staged(&mut check)
            .map_err(|error| CheckedWriteError::Readback(self.routed.error(error)))?
        {
            CheckVerdict::Match => {
                before_publish().map_err(CheckedWriteError::Publication)?;
                self.finish_with_proof()
                    .map(CheckedWrite::Published)
                    .map_err(CheckedWriteError::Publication)
            }
            CheckVerdict::Mismatch => Ok(CheckedWrite::Mismatch),
        }
    }

    /// Discard the write without publishing. Equivalent to dropping the
    /// handle; spelled out so a test (or a cancelled job) says what it means.
    pub fn abandon(self) {}
}

impl Drop for WriteHandle {
    fn drop(&mut self) {
        if !self.published {
            self.sink.abandon();
        }
    }
}

/// A single filesystem watch notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub path: VPath,
    pub kind: WatchEventKind,
}

/// Kind of change reported by [`WatchStream`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEventKind {
    Created,
    Modified,
    Deleted,
    /// Provider lost the watch; callers should re-subscribe.
    Rescan,
}

/// Outcome of a non-blocking [`WatchStream::try_recv`].
pub enum TryRecvResult {
    /// An event (or a provider-reported error) was ready.
    Event(Result<WatchEvent>),
    /// No event is currently pending; the stream remains usable — call
    /// `try_recv`/`recv` again later.
    Empty,
    /// The stream has terminated: the paired [`WatchGuard`] was dropped (or
    /// the producer went away). No more events will ever arrive.
    Terminated,
}

impl std::fmt::Debug for TryRecvResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Event(event) => f.debug_tuple("Event").field(event).finish(),
            Self::Empty => write!(f, "Empty"),
            Self::Terminated => write!(f, "Terminated"),
        }
    }
}

struct WatchQueue {
    buf: std::collections::VecDeque<Result<WatchEvent>>,
    capacity: usize,
    sender_count: usize,
    overflow: bool,
    terminated: bool,
    woken: bool,
    stream_closed: bool,
}

struct WatchChannel {
    state: std::sync::Mutex<WatchQueue>,
    cv: std::sync::Condvar,
}

impl WatchChannel {
    fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            state: std::sync::Mutex::new(WatchQueue {
                buf: std::collections::VecDeque::new(),
                capacity: capacity.max(1),
                sender_count: 1,
                overflow: false,
                terminated: false,
                woken: false,
                stream_closed: false,
            }),
            cv: std::sync::Condvar::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WatchQueue> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Non-blocking wakeup handle for a [`WatchStream`].
///
/// Calling [`Self::wake`] interrupts an active [`WatchStream::recv_timeout`]
/// immediately without blocking on or dropping the stream's [`WatchGuard`].
#[derive(Clone)]
pub struct WatchWake {
    channel: Arc<WatchChannel>,
}

impl std::fmt::Debug for WatchWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchWake").finish_non_exhaustive()
    }
}

impl WatchWake {
    /// Wake any thread currently waiting in [`WatchStream::recv_timeout`].
    pub fn wake(&self) {
        let mut q = self.channel.lock();
        q.woken = true;
        drop(q);
        self.channel.cv.notify_all();
    }
}

/// Producer handle used to emit [`WatchEvent`]s into a paired [`WatchStream`].
///
/// Cloneable: hand copies to however many producer tasks/threads need to
/// feed the same stream. Sending after the paired stream (and its
/// [`WatchGuard`]) is gone is a silent no-op — nobody is left to observe it.
///
/// Sends never block the producer: a full buffer drops the event and marks
/// overflow so the consumer recovers via [`WatchEventKind::Rescan`] (see
/// [`WATCH_CHANNEL_CAPACITY`]).
pub struct WatchSender {
    channel: Arc<WatchChannel>,
    /// F77 diagnosis: shared (depth, peak) counters for the paired
    /// [`WatchStream`]'s internal channel — see that struct's `diag_*`
    /// methods. `#[cfg(feature = "soak-diag")]` only: no field, no atomic
    /// op, on the default production path.
    #[cfg(feature = "soak-diag")]
    diag_depth: Arc<AtomicI64>,
    #[cfg(feature = "soak-diag")]
    diag_peak: Arc<AtomicI64>,
}

impl Clone for WatchSender {
    fn clone(&self) -> Self {
        {
            let mut q = self.channel.lock();
            q.sender_count = q.sender_count.saturating_add(1);
        }
        Self {
            channel: Arc::clone(&self.channel),
            #[cfg(feature = "soak-diag")]
            diag_depth: Arc::clone(&self.diag_depth),
            #[cfg(feature = "soak-diag")]
            diag_peak: Arc::clone(&self.diag_peak),
        }
    }
}

impl Drop for WatchSender {
    fn drop(&mut self) {
        let notify = {
            let mut q = self.channel.lock();
            q.sender_count = q.sender_count.saturating_sub(1);
            q.sender_count == 0
        };
        if notify {
            self.channel.cv.notify_all();
        }
    }
}

impl std::fmt::Debug for WatchSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchSender").finish_non_exhaustive()
    }
}

impl WatchSender {
    /// Emit one event (or provider error) into the paired stream.
    ///
    /// Never blocks. If the bounded buffer is full, the event is dropped and
    /// an overflow flag is set so the consumer recovers with a `Rescan`
    /// rather than retaining unbounded backlog (F77).
    pub fn send(&self, event: Result<WatchEvent>) {
        let mut q = self.channel.lock();
        if q.stream_closed {
            return;
        }
        if q.buf.len() >= q.capacity {
            q.overflow = true;
            drop(q);
            self.channel.cv.notify_one();
            return;
        }
        q.buf.push_back(event);
        #[cfg(feature = "soak-diag")]
        {
            let depth = self.diag_depth.fetch_add(1, Ordering::Relaxed) + 1;
            self.diag_peak.fetch_max(depth, Ordering::Relaxed);
        }
        drop(q);
        self.channel.cv.notify_one();
    }
}

/// Cancellation guard paired 1:1 with a [`WatchStream`].
///
/// Dropping the guard terminates the stream: subsequent `recv` calls return
/// `None` and `try_recv` calls return [`TryRecvResult::Terminated`], even if
/// [`WatchSender`] handles are still alive elsewhere. Providers may attach a
/// cleanup action (e.g. tearing down a `notify` watcher/thread) that runs
/// exactly once, when the guard is dropped.
pub struct WatchGuard {
    channel: Arc<WatchChannel>,
    cleanup: Option<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for WatchGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchGuard").finish_non_exhaustive()
    }
}

impl WatchGuard {
    /// Attach (or replace) the cleanup action run once, when this guard is
    /// dropped. Intended for provider-owned teardown, e.g. dropping a
    /// `notify` watcher so it stops emitting into the channel.
    pub fn set_cleanup(&mut self, cleanup: impl FnOnce() + Send + 'static) {
        self.cleanup = Some(Box::new(cleanup));
    }
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        // Signal termination first: the stream must observe it regardless
        // of whether cleanup runs synchronously or panics.
        {
            let mut q = self.channel.lock();
            q.terminated = true;
        }
        self.channel.cv.notify_all();
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}

/// Streaming watch notifications, backed by an internal **bounded** channel
/// ([`WATCH_CHANNEL_CAPACITY`]).
///
/// Providers MUST NOT debounce events — that is the engine's responsibility
/// (a later phase). This type only carries whatever the provider emits. When
/// the producer outruns the consumer, overflow collapses to a synthetic
/// [`WatchEventKind::Rescan`] rather than growing memory with event count.
pub struct WatchStream {
    channel: Arc<WatchChannel>,
    /// Optional guard folded into the stream's own lifetime (see
    /// [`Self::with_guard`]). Never read, only held: its `Drop` impl is the
    /// entire point.
    _guard: Option<WatchGuard>,
    /// F77 diagnosis: (current depth, high-water mark) of events buffered
    /// in `rx` but not yet drained — see [`Self::diag_channel_depth`].
    /// `#[cfg(feature = "soak-diag")]` only.
    #[cfg(feature = "soak-diag")]
    diag_depth: Arc<AtomicI64>,
    #[cfg(feature = "soak-diag")]
    diag_peak: Arc<AtomicI64>,
}

impl Drop for WatchStream {
    fn drop(&mut self) {
        let mut q = self.channel.lock();
        q.stream_closed = true;
        q.buf.clear();
    }
}

impl std::fmt::Debug for WatchStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchStream").finish_non_exhaustive()
    }
}

impl WatchStream {
    /// Build a channel-backed stream paired with a producer handle
    /// ([`WatchSender`]) and a cancellation guard ([`WatchGuard`]), using
    /// [`WATCH_CHANNEL_CAPACITY`].
    pub fn channel() -> (Self, WatchSender, WatchGuard) {
        Self::channel_with_capacity(WATCH_CHANNEL_CAPACITY)
    }

    /// Like [`Self::channel`], but with an explicit buffer capacity.
    ///
    /// Used by [`Self::from_events`] so pre-populated streams are not
    /// truncated by the production cap, and by tests that need a tiny
    /// capacity to exercise overflow without sending thousands of events.
    pub fn channel_with_capacity(capacity: usize) -> (Self, WatchSender, WatchGuard) {
        let channel = WatchChannel::new(capacity);
        #[cfg(feature = "soak-diag")]
        let (diag_depth, diag_peak) = (Arc::new(AtomicI64::new(0)), Arc::new(AtomicI64::new(0)));
        let stream = Self {
            channel: Arc::clone(&channel),
            _guard: None,
            #[cfg(feature = "soak-diag")]
            diag_depth: Arc::clone(&diag_depth),
            #[cfg(feature = "soak-diag")]
            diag_peak: Arc::clone(&diag_peak),
        };
        let sender = WatchSender {
            channel: Arc::clone(&channel),
            #[cfg(feature = "soak-diag")]
            diag_depth,
            #[cfg(feature = "soak-diag")]
            diag_peak,
        };
        let guard = WatchGuard {
            channel,
            cleanup: None,
        };
        (stream, sender, guard)
    }

    /// Non-blocking wakeup handle for interrupting [`Self::recv_timeout`]
    /// from another thread without keeping the channel open or dropping
    /// [`WatchGuard`] synchronously.
    pub fn wake_handle(&self) -> WatchWake {
        WatchWake {
            channel: Arc::clone(&self.channel),
        }
    }

    /// F77 diagnosis: current number of events sitting in this stream's
    /// internal channel — sent by a [`WatchSender`] but not yet drained by
    /// [`Self::try_recv`]/[`Self::recv`]. Dev/test-only
    /// (`#[cfg(feature = "soak-diag")]`); the counter it reads does not
    /// exist in a default production build.
    #[cfg(feature = "soak-diag")]
    pub fn diag_channel_depth(&self) -> i64 {
        self.diag_depth.load(Ordering::Relaxed)
    }

    /// F77 diagnosis: high-water mark of [`Self::diag_channel_depth`] since
    /// this stream was created. Dev/test-only.
    #[cfg(feature = "soak-diag")]
    pub fn diag_channel_peak(&self) -> i64 {
        self.diag_peak.load(Ordering::Relaxed)
    }

    /// F77 diagnosis: clone of the shared (depth, peak) counters, so a
    /// caller can keep sampling after this `WatchStream` has been moved
    /// into another thread (e.g. `quickthorn_core`'s watch worker owns the
    /// stream; `ListingSession` keeps these handles to sample from outside
    /// that thread). Dev/test-only.
    #[cfg(feature = "soak-diag")]
    pub fn diag_counters(&self) -> (Arc<AtomicI64>, Arc<AtomicI64>) {
        (Arc::clone(&self.diag_depth), Arc::clone(&self.diag_peak))
    }

    /// Fold a [`WatchGuard`] into this stream so dropping the stream also
    /// drops the guard — running its cleanup and marking the stream
    /// terminated — even though [`VfsProvider::watch`] only returns a bare
    /// `WatchStream` with no separate guard slot.
    ///
    /// Providers whose backing resource (e.g. a `notify` watcher) must be
    /// torn down when the caller is done with the stream use this to attach
    /// that teardown to the stream's own `Drop`, since callers only ever see
    /// the `WatchStream` value from the trait method.
    pub fn with_guard(mut self, guard: WatchGuard) -> Self {
        self._guard = Some(guard);
        self
    }

    /// Empty watch stream (useful for unsupported / no-op providers).
    ///
    /// Terminates immediately: its sender and guard are dropped on the spot.
    pub fn empty() -> Self {
        let (stream, _sender, _guard) = Self::channel();
        stream
    }

    /// Build a stream already populated with precomputed events.
    ///
    /// All events are enqueued up front, then the sender/guard are dropped —
    /// the stream yields every event in order and terminates after the last.
    /// Capacity is sized to `events.len()` so the production
    /// [`WATCH_CHANNEL_CAPACITY`] does not truncate fixture streams.
    pub fn from_events(events: Vec<WatchEvent>) -> Self {
        let (stream, sender, _guard) = Self::channel_with_capacity(events.len().max(1));
        for event in events {
            sender.send(Ok(event));
        }
        stream
    }

    /// Pop one item from the locked queue (preferring overflow Rescan over
    /// buffered events), returning `None` when no event is currently ready.
    fn pop_locked(&self, q: &mut WatchQueue) -> Option<Result<WatchEvent>> {
        if q.overflow {
            q.overflow = false;
            let dropped = q.buf.len();
            q.buf.clear();
            for _ in 0..dropped {
                self.diag_note_dequeue();
            }
            return Some(Ok(WatchEvent {
                path: VPath::root(),
                kind: WatchEventKind::Rescan,
            }));
        }
        let event = q.buf.pop_front()?;
        self.diag_note_dequeue();
        Some(event)
    }

    /// Blocking receive: the next event, or `None` once the stream has
    /// terminated (guard dropped / producer gone).
    pub fn recv(&self) -> Option<Result<WatchEvent>> {
        let mut q = self.channel.lock();
        loop {
            if let Some(event) = self.pop_locked(&mut q) {
                return Some(event);
            }
            if q.terminated || q.sender_count == 0 {
                return None;
            }
            q = self
                .channel
                .cv
                .wait(q)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Non-blocking receive: never blocks, even while the stream is alive
    /// and no event is pending.
    pub fn try_recv(&self) -> TryRecvResult {
        let mut q = self.channel.lock();
        if let Some(event) = self.pop_locked(&mut q) {
            return TryRecvResult::Event(event);
        }
        if q.terminated || q.sender_count == 0 {
            TryRecvResult::Terminated
        } else {
            TryRecvResult::Empty
        }
    }

    /// Wait up to `timeout` for the next event, waking immediately when an
    /// event arrives, the stream terminates, or [`WatchWake::wake`] is called.
    pub fn recv_timeout(&self, timeout: std::time::Duration) -> TryRecvResult {
        let deadline = std::time::Instant::now() + timeout;
        let mut q = self.channel.lock();
        loop {
            if let Some(event) = self.pop_locked(&mut q) {
                return TryRecvResult::Event(event);
            }
            if q.terminated || q.sender_count == 0 {
                return TryRecvResult::Terminated;
            }
            if q.woken {
                q.woken = false;
                return TryRecvResult::Empty;
            }
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return TryRecvResult::Empty;
            };
            let (guard, wait_res) = self
                .channel
                .cv
                .wait_timeout(q, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q = guard;
            if wait_res.timed_out() {
                if let Some(event) = self.pop_locked(&mut q) {
                    return TryRecvResult::Event(event);
                }
                if q.terminated || q.sender_count == 0 {
                    return TryRecvResult::Terminated;
                }
                q.woken = false;
                return TryRecvResult::Empty;
            }
        }
    }

    /// F77 diagnosis: record that one event was just dequeued — mirrors the
    /// increment [`WatchSender::send`] does on enqueue. A no-op with the
    /// feature off (inlines to nothing; no field to update).
    #[cfg(feature = "soak-diag")]
    fn diag_note_dequeue(&self) {
        self.diag_depth.fetch_sub(1, Ordering::Relaxed);
    }

    #[cfg(not(feature = "soak-diag"))]
    fn diag_note_dequeue(&self) {}
}

impl Iterator for WatchStream {
    type Item = Result<WatchEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        self.recv()
    }
}

/// Coarse identity of a VFS provider at the storage layer.
///
/// This enum is deliberately non-exhaustive so new provider implementations can
/// be classified without making downstream VFS consumers exhaustively match an
/// evolving storage-layer contract. The versioned frontend mirror is owned by
/// `quickthorn-api`, with explicit conversion in `quickthorn-core`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    /// Provider exists but has not classified itself.
    Unknown,
    /// Host filesystem provider.
    Local,
    /// SFTP-backed remote filesystem.
    Sftp,
    Ftp,
    WebDav,
    /// Archive mounted as a filesystem.
    Archive,
    /// Read-only Git revision tree mounted as a filesystem.
    GitRevision,
    /// Synthetic or in-memory filesystem.
    Virtual,
}

/// A provider-owned directory binding for reviewed sync work. The directory
/// and its mount are pinned for the life of this object. Paths delegated to
/// the provider are single children of that directory.
pub trait SyncDirectory {
    fn provider(&self) -> &dyn VfsProvider;
    fn directory(&self) -> &VPath;
    fn list(&self) -> Result<ListingStream> {
        self.provider().list(
            self.directory(),
            ListOptions {
                max_workers: Some(0),
                ..ListOptions::default()
            },
        )
    }
    fn identity(&self) -> Result<ObjectIdentity>;
    fn root_identity(&self) -> ObjectIdentity;
    fn check_leaf(&self, path: &VPath) -> Result<()>;
    fn create_directory(&self, path: &VPath, tag: &UndoBackupTag) -> Result<ObjectIdentity>;
    fn stage_file(&self, path: &VPath, options: WriteOptions) -> Result<WriteHandle> {
        self.provider().write(path, options)
    }
    fn read_file(&self, path: &VPath) -> Result<(ReadHandle, ObjectIdentity)>;
    /// Keep exactly the reviewed file under a restorable backup tag.
    fn stash_file(&self, path: &VPath, proof: &MutationProof, tag: &UndoBackupTag) -> Result<()>;
    /// Remove the reviewed directory only if the kernel can remove it as empty.
    fn remove_empty(
        &self,
        path: &VPath,
        identity: ObjectIdentity,
        tag: &UndoBackupTag,
    ) -> Result<()>;
}

/// What [`VfsProvider::undo_identities`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoIdentities {
    /// Every mount and its identity. `None` where the storage claims undo but
    /// cannot prove which storage it is, such as a FAT drive.
    pub drives: Vec<(VPath, Option<String>)>,
    /// The one identity of all drives together that versions up to 0.9.1
    /// recorded. It only serves to recognise their steps.
    pub all_drives: String,
}

/// Central VFS abstraction (ARCHITECTURE §5.2).
///
/// Required methods: [`list`](Self::list), [`metadata`](Self::metadata),
/// [`capabilities`](Self::capabilities).
/// Optional methods default to [`VfsError::Unsupported`] — never panic.
///
/// # The write-side contract
///
/// Everything below is **normative**: a new provider is implementable from
/// this text alone, and two providers that both satisfy it cannot disagree on
/// a semantic the operation engine depends on. Where platforms already agree
/// (replacing a file you named yourself), the contract follows them; where
/// they disagree (rename over an existing entry), it picks the **safe** side
/// and gives callers an explicit, race-free way to ask for the other.
///
/// ## Atomic publish
///
/// A provider MUST NOT make a destination observable at its final name until
/// its content is complete and flushed. Concretely, for the whole life of a
/// [`WriteHandle`] and until [`WriteHandle::finish`] returns `Ok`:
///
/// - no operation — [`list`](Self::list), [`metadata`](Self::metadata),
///   [`read`](Self::read) — may reveal the destination or partial content at
///   it. "Hidden from `list` but visible to `metadata`" does not satisfy this;
///   the staged content must not be reachable at all.
/// - if the destination already existed, it keeps its **previous content, in
///   full**. A failed or abandoned overwrite is not allowed to truncate it.
/// - any temporary the provider uses MUST NOT be enumerable at a name a
///   caller could see in a listing.
///
/// On `finish`, publication is atomic: an observer sees the old content or
/// the new one, never a mixture and never an intermediate size.
///
/// A chunk that fails is terminal for publication. Once
/// [`WriteHandle::write`] has returned an error the handle can no longer
/// publish: `finish` refuses and the write is abandoned, so the destination
/// keeps its previous content in full. This is enforced by [`WriteHandle`]
/// itself rather than left to each provider — the alternative is a caller
/// that "handles" a mid-file `ENOSPC` by finishing anyway and replacing a
/// good file with a prefix of a new one.
///
/// **The mechanism belongs to the provider, not to the caller and not to the
/// engine.** Only the provider knows where a same-filesystem temporary lives;
/// an archive provider rewrites a central directory and a remote provider may
/// use a server-side rename. The engine receives a *guarantee*, never a
/// procedure — which is why this is stated here rather than as a recipe in
/// `quickthorn-ops`. This is `ARCHITECTURE.md` §8.5's data-safety invariant turned
/// into a provider obligation.
///
/// A provider that genuinely cannot publish atomically reports
/// [`Capabilities::atomic_publish`] as `false` so callers can degrade
/// visibly; it MUST NOT quietly publish a partial file at its final name.
///
/// ## The one case hiding the staging area does not cover
///
/// Every cleanup path above runs *code*: [`WriteHandle::abandon`], its `Drop`,
/// the unwinding of a panic. A process killed outright runs none of them, and
/// what it leaves behind is an artefact the provider has promised to keep off
/// its own surface — so nothing can subsequently see it. The caller cannot
/// list it; the provider cannot tell it apart from a live writer's file
/// without liveness checks that are platform-specific and unreliable under pid
/// reuse.
///
/// The contract closes this with [`WriteOptions::staging_tag`] and
/// [`VfsProvider::discard_incomplete`]: a caller that may be killed labels its
/// write, records that label durably *before* the write begins, and hands the
/// labels back after a restart. The provider keeps sole knowledge of how it
/// stages; the caller supplies only the knowledge the provider cannot have,
/// which is that a particular write is no longer in flight.
///
/// ## Capability flags are obligations
///
/// See [`Capabilities`]: a flag reported `true` is a promise that the
/// operation is implemented and honours this contract, and a flag reported
/// `false` obliges the operation to return [`VfsError::Unsupported`] having
/// changed nothing.
pub trait VfsProvider {
    fn create_link(
        &self,
        _link: &VPath,
        _kind: LinkKind,
        _target: &LinkTarget,
    ) -> Result<LinkCreated> {
        unsupported("create_link")
    }
    fn remove_link_guarded(&self, _link: &VPath, _guard: &LinkGuard) -> Result<()> {
        unsupported("remove_link_guarded")
    }
    /// True only when the paths are known to span volumes without any I/O.
    /// The creation primitive remains authoritative for unobserved mounts.
    fn different_link_volumes(&self, _link: &VPath, _target: &VPath) -> bool {
        false
    }
    /// Whether a rename from one path to the other can work, so far as is easy
    /// to find out. A wrong yes costs time only: the rename itself then says no.
    fn may_move_by_name(&self, from: &VPath, to: &VPath) -> bool {
        !self.different_link_volumes(to, from)
    }
    fn same_link_provider(&self, _link: &VPath, _target: &VPath) -> bool {
        true
    }

    /// List without starting or joining transport recovery.
    fn list_without_recovery(&self, path: &VPath, opts: ListOptions) -> Result<ListingStream> {
        self.list(path, opts)
    }

    /// Bind an existing regular directory within the selected sync root.
    /// Providers must refuse if they cannot keep subsequent operations on
    /// the directory that was opened, or prove a descendant mount boundary.
    fn bind_sync_directory(
        &self,
        root: &VPath,
        directory: &VPath,
    ) -> Result<Box<dyn SyncDirectory + '_>> {
        let _ = (root, directory);
        unsupported("bind_sync_directory")
    }

    /// Check that an existing sync entry is on the same filesystem mount as
    /// the selected root and does not traverse a link. A selected root may
    /// itself be a mount point. Physical providers must supply native proof.
    fn check_sync_boundary(&self, root: &VPath, path: &VPath) -> Result<()> {
        let _ = (root, path);
        if matches!(
            self.kind(),
            ProviderKind::Archive | ProviderKind::GitRevision
        ) {
            Ok(())
        } else {
            unsupported("check_sync_boundary")
        }
    }

    /// Stable identifier of the content-identity source for entries at `path`
    /// (for example, a canonical Git repository object store), or `None` when
    /// entries do not carry comparable content identities.
    ///
    /// Two panes compare regular files by content identity only when both sides
    /// return equal `Some(source)` identifiers.
    fn content_identity_source(&self, _path: &VPath) -> Option<String> {
        None
    }

    /// Return a stable, provider-owned identity for durable undo records.
    ///
    /// The token must identify the same storage namespace across process
    /// restarts and must change when a path could resolve to different
    /// storage. Providers that cannot make that promise return `None`; an
    /// operation engine must then leave strong undo disabled rather than
    /// inventing a shared identity.
    fn stable_undo_identity(&self) -> Option<String> {
        None
    }

    /// The identity of each drive behind a provider that serves several, so
    /// that one drive never decides whether undo works on another. `None` for
    /// a provider that is a single storage: [`Self::stable_undo_identity`]
    /// says it all.
    fn undo_identities(&self) -> Option<UndoIdentities> {
        None
    }

    /// Monotonic routing revision for dynamic mount providers.
    ///
    /// Providers whose mount table can change at runtime override this to bump
    /// whenever routes change so callers can fence cached provider-level facts
    /// without re-probing every mounted root on every item. Static providers
    /// return `0`.
    fn routing_revision(&self) -> u64 {
        0
    }

    /// Return this provider's coarse storage-layer identity.
    ///
    /// The default preserves source compatibility for existing and third-party
    /// providers: an implementation that does not classify itself remains an
    /// explicit [`ProviderKind::Unknown`].
    fn kind(&self) -> ProviderKind {
        ProviderKind::Unknown
    }

    /// Whether this exact route is owned by a local filesystem provider.
    fn is_local_at(&self, _path: &VPath) -> bool {
        self.kind() == ProviderKind::Local
    }

    /// The file underneath an exact archive mount, when this provider routes
    /// an archive path to its member tree.
    fn archive_backing_file(
        &self,
        _path: &VPath,
    ) -> Option<(std::sync::Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        None
    }

    /// Find out whether this member belongs to the given archive and needs
    /// decryption. Normal providers have no encrypted members.
    fn archive_member_encrypted(&self, _path: &VPath, _archive: &VPath) -> Result<bool> {
        Ok(false)
    }

    /// Process-local fingerprint for transfer-rate intervals. Static leaf
    /// providers need no override. Routers include their serving provider and
    /// routing revision, without filesystem I/O. Never a mutation/Undo proof.
    fn transfer_scope(&self, path: &VPath) -> u64 {
        let _ = path;
        0
    }

    /// Bounded, read-only reference to a live, provider-owned recovery
    /// attempt affecting `path` right now — `None` when nothing is
    /// retrying. Reading this must never start, extend or cancel anything
    /// (`frontend-api` spec: "a bounded snapshot... without launching
    /// another retry").
    ///
    /// The default answers `None`: only a provider whose operations can
    /// genuinely block on a recoverable transport failure overrides this
    /// (today, [`crate::SftpProvider`]).
    fn recovery_attempt(&self, path: &VPath) -> Option<ProviderRecoveryRef> {
        let _ = path;
        None
    }

    /// Stop the retry [`Self::recovery_attempt`] would report for `path`, if
    /// `attempt_id` is still the live one. Every operation waiting on it
    /// (including others sharing the same connection) settles with a typed
    /// outcome; a stale/unknown attempt id, or one that had already settled
    /// before this call reached it, answers with that real
    /// [`ProviderRecoveryOutcome`] rather than a bare `bool`.
    ///
    /// The default is a no-op answering [`ProviderRecoveryOutcome::UnknownOrStale`]:
    /// only a provider that can genuinely be retrying overrides this.
    fn stop_recovery_attempt(&self, path: &VPath, attempt_id: u64) -> ProviderRecoveryOutcome {
        let _ = (path, attempt_id);
        ProviderRecoveryOutcome::UnknownOrStale
    }

    /// True from the moment the retry attempt backing `path` settles
    /// Exhausted or Stopped, until the next attempt genuinely Reconnects —
    /// the authoritative "this provider's session is genuinely gone" fact
    /// (task 3.4, `remote-recovery` spec, "Connection drops after
    /// listing"). A pure state read — never dials the network, never
    /// starts a retry — so it is safe to call under any lock that must not
    /// hold provider I/O.
    ///
    /// The default answers `false`: only a provider whose operations can
    /// genuinely lose a shared connection overrides this (today,
    /// [`crate::SftpProvider`], via [`crate::SftpConnection::lost_provider_signal`]).
    fn lost_provider_signal(&self, path: &VPath) -> bool {
        let _ = path;
        false
    }

    /// Whether this provider resolves names under `path` without regard to
    /// letter case — two paths that differ only in case name the same entry.
    /// Callers comparing path identities (find's overlapping-root rule) fold
    /// case where this says so, and compare names exactly otherwise.
    ///
    /// The default is `false` (names are exact: POSIX local, SFTP, archives).
    /// [`crate::LocalProvider`] answers `true` on Windows, the file systems'
    /// default there; per-directory case sensitivity (WSL) is not detected.
    /// On macOS it asks the disk that holds `path`.
    /// A routing provider answers for the mount serving `path`. Aliases a
    /// provider cannot see from names alone — symlinks, junctions, bind
    /// mounts — are not folded.
    fn case_insensitive_names(&self, path: &VPath) -> bool {
        let _ = path;
        false
    }

    /// How many independent item operations a caller may run against this
    /// provider concurrently (`vfs-write` spec, "Providers advertise how many
    /// items may run in parallel").
    ///
    /// The default is one: a provider that says nothing stays serial. A
    /// provider reporting more than one promises that every write-side
    /// obligation — atomic publish, no-replace, no surviving staging artefact
    /// — holds for concurrent writes to distinct destinations, including
    /// destinations in the same directory.
    ///
    /// A routing provider answers this pathless form conservatively; callers
    /// deciding how wide to run one source/destination pair use
    /// [`Self::parallel_items_between`].
    fn parallel_items(&self) -> usize {
        1
    }

    /// Opt in to concurrent ZIP source reads through this same provider.
    /// Other providers need not be thread-safe.
    #[doc(hidden)]
    fn parallel_reader(&self) -> Option<&(dyn VfsProvider + Sync)> {
        None
    }

    /// Internal handle used by [`crate::MountedProvider`] to bridge cross-mount
    /// local-to-local [`Self::fast_copy`] calls while keeping non-local
    /// cross-mount copies fail-closed.
    #[doc(hidden)]
    fn local_provider_ref(&self) -> Option<&crate::LocalProvider> {
        None
    }

    /// [`Self::parallel_items`] for work that reads under `source` and writes
    /// under `dest`.
    ///
    /// Single-backend providers inherit the default, which ignores the paths.
    /// A composite provider overrides it and reports no more than the smaller
    /// of what the constituents serving `source` and `dest` report.
    fn parallel_items_between(&self, source: &VPath, dest: &VPath) -> usize {
        let _ = (source, dest);
        self.parallel_items()
    }

    /// Browse index progress or archive format notices, when available.
    fn archive_index_status(&self) -> Option<crate::ArchiveIndexStatus> {
        None
    }

    /// List directory entries at `path` as a stream.
    ///
    /// # Errors
    ///
    /// - [`VfsError::NotFound`] — `path` does not exist.
    /// - [`VfsError::NotADirectory`] — `path` exists but is not a directory.
    /// - [`VfsError::Unsupported`] — `capabilities().list` is `false`.
    fn list(&self, path: &VPath, opts: ListOptions) -> Result<ListingStream> {
        let _ = (path, opts);
        unsupported("list")
    }

    /// Whether reading the file at `path` would first download it from a cloud
    /// service. Asked, right before the read, by everything that reads files
    /// the user did not ask to open. A folder never is, nor is anything the
    /// provider cannot tell.
    fn is_online_only(&self, path: &VPath) -> bool {
        let _ = path;
        false
    }

    /// Read metadata for a single node.
    ///
    /// # Errors
    ///
    /// - [`VfsError::NotFound`] — `path` does not exist.
    /// - [`VfsError::Unsupported`] — `capabilities().metadata` is `false`.
    fn metadata(&self, path: &VPath) -> Result<Metadata> {
        let _ = path;
        unsupported("metadata")
    }

    /// Read a stable identity for one operation's cursor evidence. This may
    /// perform provider I/O; never call it for every listing or copy row.
    /// It is observation, not authorization for a filesystem mutation.
    fn observe_identity(&self, path: &VPath) -> Result<Option<ObjectIdentity>> {
        self.metadata(path).map(|metadata| metadata.object_identity)
    }

    /// Sample the final node without following it or probing its link target.
    ///
    /// Links report [`FileType::Symlink`] with `target: None`. Parent links
    /// chosen through navigation remain allowed. All other metadata fields
    /// describe the sampled node, as with [`Self::metadata`]. Implementations
    /// must not call enriched metadata and discard its following target hint.
    /// The default returns [`VfsError::Unsupported`] without a fallback.
    fn metadata_no_follow(&self, path: &VPath) -> Result<Metadata> {
        let _ = path;
        unsupported("metadata_no_follow")
    }

    /// Read at most `limit + 1` bytes from a regular file, without following
    /// the final component. The extra byte lets callers detect oversize data.
    ///
    /// The opened handle must be checked before reading. Links (including
    /// name-surrogate reparse points) return [`VfsError::LinkRefused`],
    /// directories [`VfsError::IsADirectory`], and other special files
    /// [`VfsError::NotRegularFile`], without blocking for a writer. Parent
    /// links remain allowed. `limit + 1` overflow is [`VfsError::InvalidInput`].
    /// Unsupported providers never fall back to ordinary following reads.
    fn read_bounded_no_follow(&self, path: &VPath, limit: usize) -> Result<Vec<u8>> {
        let _ = (path, limit);
        unsupported("read_bounded_no_follow")
    }

    /// Open `path` for reading.
    ///
    /// Returns a [`ReadHandle`] yielding the content incrementally; the file
    /// is never materialised whole by this call. The handle reads the content
    /// as of the moment it was opened — a provider is not obliged to reflect
    /// writes that land afterwards.
    ///
    /// # Errors
    ///
    /// - [`VfsError::NotFound`] — `path` does not exist.
    /// - [`VfsError::IsADirectory`] — `path` is a directory.
    /// - [`VfsError::NotADirectory`] — a parent component of `path` is not a
    ///   directory.
    /// - [`VfsError::InvalidInput`] — `path` is not a regular file (a FIFO,
    ///   socket or device), whose read could block or never end.
    /// - [`VfsError::Unsupported`] — `capabilities().read` is `false`.
    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        let _ = path;
        unsupported("read")
    }

    /// Open a stream whose archive preparation can stop when the caller cancels.
    /// Providers without archive preparation inherit the ordinary read path.
    fn read_cancellable(&self, path: &VPath, cancel: ReadCancellation) -> Result<ReadHandle> {
        let _ = cancel;
        self.read(path)
    }

    /// Open `path` for writing, replacing any file already there.
    ///
    /// Returns a [`WriteHandle`] that accepts bytes incrementally. **Nothing
    /// is published until [`WriteHandle::finish`] succeeds** — see the
    /// atomic-publish section on this trait. Dropping the handle abandons the
    /// write and leaves the destination exactly as it was.
    ///
    /// # Behaviour when the target exists
    ///
    /// An existing **file** at `path` is replaced when the write completes,
    /// and is left untouched — complete, at its original content — if the
    /// write is abandoned or fails. This matches every platform's
    /// create-or-truncate default, so following it costs nothing and
    /// surprises no one. An existing **directory** is never replaced:
    /// the call fails at open with [`VfsError::IsADirectory`].
    ///
    /// The parent directory must already exist; `write` never creates one
    /// (`mkdir -p` is the caller's decision to make, not a side effect of
    /// writing a file).
    ///
    /// # Errors
    ///
    /// - [`VfsError::NotFound`] — the parent directory of `path` does not
    ///   exist.
    /// - [`VfsError::NotADirectory`] — a parent component of `path` is not a
    ///   directory.
    /// - [`VfsError::IsADirectory`] — `path` exists and is a directory.
    /// - [`VfsError::Unsupported`] — `capabilities().write` is `false`.
    ///
    /// Failures that only surface once bytes are flowing (out of space,
    /// permissions revoked, a remote hanging up) are reported by
    /// [`WriteHandle::write`] or [`WriteHandle::finish`], not here.
    fn write(&self, path: &VPath, opts: WriteOptions) -> Result<WriteHandle> {
        let _ = (path, opts);
        unsupported("write")
    }

    /// Attempt exclusive publication of a complete, validated archive member.
    /// Only for a journalled new file. None leaves the ordinary staging and
    /// conflict path in charge. Never replace a file or publish on interruption.
    fn try_publish_member(
        &self,
        path: &VPath,
        bytes: &[u8],
        interrupted: &dyn Fn() -> bool,
    ) -> Option<Result<WritePublication>> {
        self.try_publish_member_in(path, bytes, interrupted, &Default::default())
    }

    /// As above, sharing verified parents for one worker's extraction batch.
    fn try_publish_member_in(
        &self,
        _path: &VPath,
        _bytes: &[u8],
        _interrupted: &dyn Fn() -> bool,
        _folders: &quickthorn_platform::file_batch::FolderBatch,
    ) -> Option<Result<WritePublication>> {
        None
    }

    /// Discard whatever this provider staged for a write to `dest` under
    /// `tag`, if anything survives.
    ///
    /// The counterpart to [`WriteOptions::staging_tag`], and the only way an
    /// orphaned staging artefact can be removed: the provider hides those
    /// artefacts from its own surface, so no caller can find one by listing,
    /// and the provider cannot recognise a *dead* writer's artefact without
    /// cross-process liveness checks that are platform-specific and racy under
    /// pid reuse. The tag closes that gap by carrying the caller's own
    /// knowledge — recorded before the write started — of what it was about to
    /// create.
    ///
    /// # Obligations
    ///
    /// - **Idempotent.** Calling it when no such artefact exists is `Ok(())`,
    ///   not an error. Recovery does not get to know in advance which of its
    ///   recorded writes actually reached the medium.
    /// - **Scoped to the tag.** An artefact staged under a *different* tag —
    ///   including one belonging to a live, concurrent write in the same
    ///   directory — MUST be left alone. This is the obligation that makes
    ///   recovery safe to run while Quickthorn is still working.
    /// - **Never touches `dest` itself.** A published destination is a
    ///   completed write, and completed work is not this method's business.
    ///
    /// The default implementation does nothing, which is exactly right for a
    /// provider that publishes without staging.
    ///
    /// # Errors
    ///
    /// - [`VfsError::Io`] — the artefact was found and could not be removed.
    ///   A missing artefact, or a missing parent directory, is **not** an
    ///   error.
    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<()> {
        let _ = (dest, tag);
        Ok(())
    }

    /// Same-provider fast copy of `source` into a staged artefact for `dest`,
    /// then atomic publish — the same never-observable-incomplete contract as
    /// [`Self::write`].
    ///
    /// Copies in bounded segments. After each segment the provider invokes
    /// `on_segment` with cumulative bytes written so far; returning `false`
    /// asks the provider to stop, abandon the staged artefact, and leave
    /// `dest` untouched (pause/cancel seam for the operation engine).
    ///
    /// # Fallback vs failure
    ///
    /// These variants are **silent fallback** signals for this operation —
    /// the engine switches to the generic streaming path for the item once,
    /// without recording an item failure:
    ///
    /// - [`VfsError::Unsupported`] — capability miss / default impl.
    /// - [`VfsError::CrossDevice`] — EXDEV / cross-device mid fast-copy.
    /// - [`VfsError::FastCopyFallback`] — any other runtime "please fall back".
    ///
    /// See [`VfsError::is_fast_copy_fallback`]. All other variants remain hard
    /// item failures (not found, permission, …).
    ///
    /// When [`FastCopyOptions::require_proof`] is true, a successful report
    /// must contain a strong proof derived during publication. A provider
    /// that cannot do that must return a typed fallback before changing
    /// `dest`, so the caller can use its proof-producing streaming path.
    ///
    /// The default implementation reports [`VfsError::Unsupported`] and
    /// changes nothing.
    ///
    /// # Errors
    ///
    /// - [`VfsError::Unsupported`] — `capabilities().fast_copy` is `false`.
    /// - [`VfsError::CrossDevice`] — source and staged dest cross a device
    ///   boundary the platform fast path cannot span.
    /// - [`VfsError::FastCopyFallback`] — fast path unavailable at runtime.
    /// - Other [`VfsError`] variants — real item failures (see above).
    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: FastCopyOptions,
        on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
    ) -> Result<FastCopyReport> {
        let _ = (source, dest, opts, on_segment);
        unsupported("fast_copy")
    }

    /// Capture a strong, bounded proof of the current file content or direct
    /// directory child set at `path`.
    ///
    /// A provider must not advertise this capability when it can only compare
    /// size or coarse modification time.
    fn capture_mutation_proof(&self, path: &VPath) -> Result<MutationProof> {
        let _ = path;
        unsupported("capture_mutation_proof")
    }

    /// [`Self::capture_mutation_proof`] of a file whose content the caller has
    /// reason to trust, without reading it where the provider can.
    fn capture_identity_proof(&self, path: &VPath) -> Result<MutationProof> {
        self.capture_mutation_proof(path)
    }

    /// Capture a bounded provider token that follows one entry across rename.
    ///
    /// The token must stay stable when the entry's content changes. Providers
    /// that cannot preserve that identity return `Unsupported`; callers may
    /// still perform the rename but must not claim a reversible relocation.
    fn capture_relocation_identity(&self, path: &VPath) -> Result<String> {
        let _ = path;
        unsupported("capture_relocation_identity")
    }

    /// Observe the current entry using the scheme of an existing Undo token.
    fn inspect_relocation_identity(&self, path: &VPath, recorded: &str) -> Result<String> {
        let _ = recorded;
        self.capture_relocation_identity(path)
    }

    /// Capture the relocation identity of a known directory. Some providers
    /// can prove directory identity even when generic rename Undo is unavailable.
    fn capture_directory_relocation_identity(&self, path: &VPath) -> Result<String> {
        self.capture_relocation_identity(path)
    }

    /// Move an exact directory to a vacant name in the reviewed parent.
    fn relocate_checked_directory(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        parent: &quickthorn_platform::folder_identity::FolderIdentity,
        guard_tag: &UndoBackupTag,
    ) -> Result<GuardedRelocationOutcome> {
        let _ = (from, to, identity, parent, guard_tag);
        unsupported("relocate_checked_directory")
    }

    /// Compare `proof` with the current entry state at `path`.
    ///
    /// `Ok(false)` means the entry changed or disappeared. Unsupported proof
    /// schemes also compare false rather than being accepted accidentally.
    fn mutation_proof_matches(&self, path: &VPath, proof: &MutationProof) -> Result<bool> {
        let _ = (path, proof);
        unsupported("mutation_proof_matches")
    }

    /// Delete only if `proof` still matches, using the journal-owned `tag` for
    /// any private quarantine needed to make comparison and deletion safe.
    ///
    /// A mismatch returns [`GuardedDeleteOutcome::Stale`] only after the exact
    /// entry is back at `path`. If another entry occupies `path` before that
    /// restore, the provider returns a typed collision/error and retains the
    /// quarantined entry under `(path, tag)` for recovery.
    ///
    /// [`DeleteMode::Recursive`] must be refused: a direct-child proof cannot
    /// authorize deletion of an entire subtree.
    /// This method must not be implemented as a public
    /// `mutation_proof_matches` call followed later by [`Self::delete`].
    fn delete_if_proof_matches(
        &self,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
        tag: &UndoBackupTag,
    ) -> Result<GuardedDeleteOutcome> {
        let _ = (path, mode, proof, tag);
        unsupported("delete_if_proof_matches")
    }

    /// Return a journalled cross-volume move through one proof-checked
    /// source handle. Never replace an occupant. None means nothing was
    /// published and the ordinary copy and guarded delete must decide.
    fn try_return_moved_file(
        &self,
        current: &VPath,
        original: &VPath,
        proof: &MutationProof,
    ) -> Option<Result<GuardedRelocationOutcome>> {
        self.try_return_moved_file_in(current, original, proof, &Default::default())
    }

    /// Return a file within one group of independent undo steps.
    fn try_return_moved_file_in(
        &self,
        _current: &VPath,
        _original: &VPath,
        _proof: &MutationProof,
        _folders: &quickthorn_platform::file_batch::FolderBatch,
    ) -> Option<Result<GuardedRelocationOutcome>> {
        None
    }

    /// Move the public entry at `dest` into private undo-backup storage under
    /// the exact `(dest, tag)` key.
    fn stash_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> Result<()> {
        let _ = (dest, tag);
        unsupported("stash_undo_backup")
    }

    /// [`Self::stash_undo_backup`] for many entries, each with its own answer.
    /// The caller has every `(dest, tag)` safe on disk before it asks, so the
    /// provider need not wait for its own records of them.
    fn stash_undo_backups(&self, entries: &[(&VPath, &UndoBackupTag)]) -> Vec<Result<()>> {
        entries
            .iter()
            .map(|(dest, tag)| self.stash_undo_backup(dest, tag))
            .collect()
    }

    /// Restore the exact `(dest, tag)` backup only when `dest` is vacant.
    ///
    /// An occupied destination returns [`VfsError::AlreadyExists`] and keeps
    /// both the public entry and private backup unchanged for a later retry.
    fn restore_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> Result<()> {
        let _ = (dest, tag);
        unsupported("restore_undo_backup")
    }

    /// Discard the exact `(dest, tag)` backup, if present.
    ///
    /// This operation is idempotent and never examines public lookalike names.
    fn discard_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> Result<()> {
        let _ = (dest, tag);
        unsupported("discard_undo_backup")
    }

    /// Check whether the exact journal-owned backup is valid and restorable.
    /// This is a preflight hint only; guarded restoration rechecks it.
    fn undo_backup_exists(&self, dest: &VPath, tag: &UndoBackupTag) -> Result<bool> {
        let _ = (dest, tag);
        unsupported("undo_backup_exists")
    }

    /// Restore `backup` only if the current public result still matches
    /// `proof`. `rollback_tag` names the exact recovery copy of the current
    /// result while the old backup is being published.
    ///
    /// Implementations must recheck both facts at the mutation boundary and
    /// must restore the current result, or retain it under `rollback_tag`, if
    /// old-backup publication fails.
    fn restore_backup_if_proof_matches(
        &self,
        dest: &VPath,
        backup: &UndoBackupTag,
        proof: &MutationProof,
        rollback_tag: &UndoBackupTag,
    ) -> Result<GuardedBackupRestoreOutcome> {
        let _ = (dest, backup, proof, rollback_tag);
        unsupported("restore_backup_if_proof_matches")
    }

    /// Create **one** directory at `path`.
    ///
    /// Not recursive: the parent must already exist. A caller wanting
    /// `mkdir -p` walks the path itself, so that "I expected the parent to be
    /// there" stays distinguishable from "make it so".
    ///
    /// # Behaviour when the target exists
    ///
    /// Refused with [`VfsError::AlreadyExists`], whatever kind of entry is
    /// there, and the existing entry is left untouched. Deliberately **not**
    /// idempotent-success: `mkdir` returning `Ok` for a path that is already
    /// a *file* would let a caller believe it owns a directory it does not
    /// have.
    ///
    /// # Errors
    ///
    /// - [`VfsError::AlreadyExists`] — `path` already exists (any kind).
    /// - [`VfsError::NotFound`] — the parent directory does not exist.
    /// - [`VfsError::NotADirectory`] — a parent component is not a directory.
    /// - [`VfsError::Unsupported`] — `capabilities().mkdir` is `false`.
    fn mkdir(&self, path: &VPath) -> Result<()> {
        let _ = path;
        unsupported("mkdir")
    }

    /// [`Self::mkdir`], and the [`Self::capture_mutation_proof`] of the new
    /// folder. A provider may answer both from the one step that creates it.
    fn mkdir_with_proof(&self, path: &VPath) -> Result<Result<MutationProof>> {
        self.mkdir(path)?;
        Ok(self.capture_mutation_proof(path))
    }

    /// Permission bits (`0o777`) of the folder at `path`, for a copy to carry.
    ///
    /// `None` where the provider keeps none or cannot tell cheaply: the copied
    /// folder then gets the destination's defaults.
    fn folder_mode(&self, path: &VPath) -> Option<u32> {
        let _ = path;
        None
    }

    /// Delete `path` according to `mode`.
    ///
    /// [`DeleteMode::Single`] removes a file, a symlink, or an **empty**
    /// directory. Against a directory that still has entries it fails with
    /// [`VfsError::DirectoryNotEmpty`] and removes nothing — the caller has
    /// to say `Recursive` to mean it.
    ///
    /// [`DeleteMode::EmptyDirectory`] removes only an empty real directory
    /// and refuses files and symlinks with [`VfsError::NotADirectory`].
    ///
    /// [`DeleteMode::Recursive`] removes `path` and everything beneath it. On
    /// a non-directory it behaves exactly like `Single`.
    ///
    /// A `Recursive` delete that fails partway MAY leave part of the tree
    /// removed — undoing a tree walk is not something a filesystem offers —
    /// and the error names the entry it failed on. `Single` is all-or-nothing.
    ///
    /// Deleting the provider root is refused with
    /// [`VfsError::InvalidInput`]: a provider always has a root, and
    /// `delete("/")` is far more often a bug than an intention.
    ///
    /// # Errors
    ///
    /// - [`VfsError::NotFound`] — `path` does not exist.
    /// - [`VfsError::DirectoryNotEmpty`] — `Single` mode against a populated
    ///   directory.
    /// - [`VfsError::InvalidInput`] — `path` is the provider root.
    /// - [`VfsError::Unsupported`] — `capabilities().delete` is `false`.
    fn delete(&self, path: &VPath, mode: DeleteMode) -> Result<()> {
        let _ = (path, mode);
        unsupported("delete")
    }

    /// Delete a homogeneous slice of paths under `mode`, checking `interrupted`
    /// before each entry. When `stop_on_error` is true, stop after the first
    /// error so remaining items stay `None` (unattempted).
    ///
    /// Returns one entry per input path: `Some(result)` for every attempted
    /// item, or `None` once stopped and remaining items were not attempted.
    /// Providers may amortize lock acquisition and parent path resolution
    /// across contiguous siblings while keeping identical per-item semantics
    /// and error variants to [`Self::delete`].
    fn delete_batch(
        &self,
        paths: &[&VPath],
        mode: DeleteMode,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Vec<Option<Result<()>>> {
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
        outcomes
    }

    /// Copy a slice of small files in one amortized provider call, reusing
    /// bound roots, parent path resolution, ancestor geometry checks, and the
    /// shared mutation lock across contiguous siblings.
    ///
    /// Returns `None` when this provider does not implement batched small-file
    /// copies (callers fall back to per-item `fast_copy` / streaming). When
    /// `Some(outcomes)` is returned, it has length `items.len()` with
    /// `Some(result)` for every attempted item and `None` for any item skipped
    /// after `stop_on_error` or `interrupted()`. Individual items that exceed
    /// the small-file budget or need streaming return
    /// `Some(Err(VfsError::FastCopyFallback { .. }))` without aborting siblings.
    fn copy_batch(
        &self,
        items: &[CopyBatchItem<'_>],
        opts: CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Option<Vec<Option<Result<FastCopyReport>>>> {
        let _ = (items, opts, stop_on_error, interrupted);
        None
    }

    /// Verified variant of [`Self::copy_batch`]: stages each small file,
    /// independently reads back the staged bytes to compare `digest_bytes`
    /// against the source digest, invokes `before_publish` with
    /// `(item_index, bytes_copied, digest)` for every verified staged entry
    /// strictly BEFORE atomic no-replace publication, and then publishes under
    /// one shared mutation lock.
    #[allow(clippy::too_many_arguments)]
    fn copy_batch_verified(
        &self,
        items: &[CopyBatchItem<'_>],
        opts: CopyBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
        digest_bytes: &dyn Fn(&[u8]) -> [u8; 32],
        before_publish: VerifiedCopyBeforePublish<'_>,
    ) -> Option<Vec<Option<Result<FastCopyReport>>>> {
        let _ = (
            items,
            opts,
            stop_on_error,
            interrupted,
            digest_bytes,
            before_publish,
        );
        None
    }

    /// Move `from` to `to` within this provider, atomically.
    ///
    /// A directory moves with everything beneath it. On success `from` no
    /// longer exists and `to` holds exactly what `from` did; there is no
    /// observable moment where both or neither exists.
    ///
    /// # Behaviour when the destination exists
    ///
    /// **Refused by default** — [`VfsError::AlreadyExists`], with both
    /// entries left untouched. A caller that means to replace says so with
    /// [`RenameOptions::overwrite`].
    ///
    /// This is the one write-side semantic the platforms genuinely split on:
    /// POSIX `rename(2)` silently replaces the destination, while Windows
    /// `MoveFileEx` fails unless given `MOVEFILE_REPLACE_EXISTING`. Inheriting
    /// the platform default would mean the same move loses a file on Linux and
    /// stops on Windows. Quickthorn specifies the **refusing** side because
    /// ARCHITECTURE §5.4 requires that a job never silently overwrites: a
    /// refusal can always be escalated to a replacement once the engine (or
    /// the user) has decided, whereas a silent replacement cannot be undone.
    /// Providers on POSIX therefore have work to do — the platform default is
    /// the *unsafe* one here, and `rename(2)` alone does not implement this
    /// contract.
    ///
    /// With `overwrite` set, an existing **non-directory** destination is
    /// replaced atomically. A **directory** destination is never replaced,
    /// even then, and still yields [`VfsError::AlreadyExists`]: implicitly
    /// discarding a whole tree is not something a flag should buy. The same
    /// applies when `from` is a directory and `to` exists — the caller must
    /// delete the destination explicitly.
    ///
    /// Because `overwrite` is decided inside the provider, a caller never has
    /// to `metadata`-then-`rename`, which would be a race with a window wide
    /// enough to lose a file in.
    ///
    /// # Other specified cases
    ///
    /// - `from` and `to` naming the same path is a no-op that returns `Ok`
    ///   (POSIX behaviour; the platforms agree here).
    /// - Moving a directory into its own descendant is refused with
    ///   [`VfsError::InvalidInput`] — there is no sane result, and the naive
    ///   implementation loses the tree.
    /// - Renaming the provider root is refused with [`VfsError::InvalidInput`].
    ///
    /// # Errors
    ///
    /// - [`VfsError::NotFound`] — `from` does not exist, or `to`'s parent
    ///   directory does not exist.
    /// - [`VfsError::AlreadyExists`] — `to` exists and was not replaceable
    ///   (see above).
    /// - [`VfsError::NotADirectory`] — a parent component of `to` is not a
    ///   directory.
    /// - [`VfsError::InvalidInput`] — descendant move, or `from` is the root.
    /// - [`VfsError::Unsupported`] — `capabilities().rename` is `false`.
    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> Result<()> {
        let _ = (from, to, opts);
        unsupported("rename")
    }

    /// Rename and return any provider-minted facts already available on that path.
    fn rename_with_undo_facts(
        &self,
        from: &VPath,
        to: &VPath,
        opts: RenameOptions,
    ) -> Result<RenamePublication> {
        let identity = self.capture_relocation_identity(from).ok();
        self.rename(from, to, opts)?;
        Ok(RenamePublication {
            identity,
            proof: None,
        })
    }

    /// Rename a slice of same-provider leaf files in one amortized call,
    /// reusing bound roots, parent path resolution, ancestor geometry checks,
    /// and the mutation lock across contiguous siblings.
    ///
    /// Returns `None` when this provider does not implement batched renames.
    /// When `Some(outcomes)` is returned, it has length `items.len()` with
    /// `Some(result)` for every attempted item and `None` for any item skipped
    /// after `stop_on_error`, `CrossDevice`, or `interrupted()`.
    fn rename_batch(
        &self,
        items: &[RenameBatchItem<'_>],
        opts: RenameBatchOptions,
        stop_on_error: bool,
        interrupted: &dyn Fn() -> bool,
    ) -> Option<Vec<Option<Result<RenameBatchReport>>>> {
        let _ = (items, opts, stop_on_error, interrupted);
        None
    }

    /// Lightweight single-directory summary for space-usage walks: sums
    /// regular file sizes without allocating per-file names and returns only
    /// child directory / excluded symlink names. Providers that do not
    /// implement a specialized summary return `None` and callers fall back to
    /// [`Self::list`].
    fn summarize_dir(
        &self,
        path: &VPath,
        check_volume: bool,
        root_dev: Option<u64>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Option<Result<DirSummary>> {
        let _ = (path, check_volume, root_dev, cancel);
        None
    }

    /// Discard staging artefacts for a batch of `(dest, tag)` pairs.
    ///
    /// Providers that scan a parent directory may override this to enumerate
    /// each distinct parent once instead of once per tag.
    fn discard_incomplete_batch(&self, items: &[(&VPath, &StagingTag)]) -> Result<()> {
        let mut first_err: Option<VfsError> = None;
        for (dest, tag) in items {
            if let Err(err) = self.discard_incomplete(dest, tag) {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Move `from` to vacant `to` only when `from` still has `identity`.
    ///
    /// Implementations must recheck both conditions at the mutation boundary;
    /// a caller-side identity check followed by ordinary `rename` is not this
    /// contract. An occupied destination returns [`VfsError::AlreadyExists`]
    /// and preserves both entries.
    fn relocate_if_identity_matches(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        guard_tag: &UndoBackupTag,
    ) -> Result<GuardedRelocationOutcome> {
        let _ = (from, to, identity, guard_tag);
        unsupported("relocate_if_identity_matches")
    }

    /// Whether both paths route to the same provider before a target exists.
    ///
    /// Routing providers override this method. A guarded relocation still
    /// checks the endpoints, filesystem identity, and mutation capabilities.
    fn shares_relocation_provider(&self, _from: &VPath, _to: &VPath) -> bool {
        true
    }

    /// Whether this exact source/destination pair supports guarded relocation.
    fn supports_guarded_relocation(&self, from: &VPath, to: &VPath) -> bool {
        let _ = (from, to);
        false
    }

    /// Watch `path` for changes (optional capability).
    fn watch(&self, path: &VPath) -> Result<WatchStream> {
        let _ = path;
        unsupported("watch")
    }

    /// Apply a tri-state attribute patch to `path` (optional capability).
    ///
    /// Providers declare which attribute families they support via
    /// [`Capabilities::set_mtime`], [`Capabilities::set_windows_attrs`], and
    /// [`Capabilities::set_posix_mode`]. Requesting any field whose capability
    /// flag is `false` MUST return [`VfsError::Unsupported`] with
    /// `op: "set_attributes"` before modifying any other requested attribute.
    fn set_attributes(&self, path: &VPath, req: &SetAttributesRequest) -> Result<()> {
        let _ = (path, req);
        unsupported("set_attributes")
    }

    /// Project a VFS path to its native spelling without any filesystem or
    /// native I/O. Optional handoffs may call this under the workspace lock.
    /// This does not check existence, permissions or internal-file ownership;
    /// mutation workers must still use the provider's regular operations.
    /// Providers without a native mapping fail closed (no implicit downloads).
    fn project_os_path(&self, path: &VPath) -> Result<PathBuf> {
        let _ = path;
        unsupported("project_os_path")
    }

    /// Resolve `path` to a real OS filesystem path for the platform trash port.
    ///
    /// Default fails closed: only providers that own a local disk tree (e.g.
    /// [`crate::LocalProvider`]) override this. Trash execution MUST use this
    /// seam rather than branching on provider type or calling
    /// [`Self::delete`].
    ///
    /// # Errors
    ///
    /// - [`VfsError::Unsupported`] — this provider has no OS path (in-memory,
    ///   archive, remote, …).
    /// - Other variants the concrete provider uses when resolution fails
    ///   (traversal rejected, staging name, IO).
    fn to_os_path(&self, path: &VPath) -> Result<PathBuf> {
        let _ = path;
        unsupported("to_os_path")
    }

    /// True when `path` and every descendant under it are served directly by a
    /// local filesystem provider with no nested virtual/archive/remote mounts
    /// beneath it. Callers may only use native OS read-only fast paths when
    /// this returns `true`.
    fn is_direct_local_subtree(&self, _path: &VPath) -> bool {
        false
    }

    /// Losslessly map a native path back into this provider's relative space.
    /// Providers must refuse paths outside their own root and unsafe components.
    fn native_path_to_relative(&self, path: &std::path::Path) -> Result<VPath> {
        let _ = path;
        unsupported("native_path_to_relative")
    }

    /// Declare which operations this provider supports without selecting a
    /// path.
    ///
    /// A single-backend provider reports its normal flags here. A provider
    /// that routes paths to different backends returns a conservative
    /// aggregate suitable for pathless UI and queries; callers deciding a
    /// path-addressed operation use [`Self::capabilities_at`] instead.
    fn capabilities(&self) -> Capabilities;

    /// Declare which operations the backend selected for `path` supports.
    ///
    /// This is authoritative for every operation addressed by `path`.
    /// Single-backend providers inherit the default, which returns
    /// [`Self::capabilities`]. Routing providers override it and may return a
    /// typed resolution error such as [`VfsError::NoMount`].
    fn capabilities_at(&self, path: &VPath) -> Result<Capabilities> {
        let _ = path;
        Ok(self.capabilities())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    Symlink,
    Hardlink,
    Junction,
}

impl Capabilities {
    pub fn supports_link(&self, kind: LinkKind) -> bool {
        match kind {
            LinkKind::Symlink => self.create_symlink,
            LinkKind::Hardlink => self.create_hardlink,
            LinkKind::Junction => self.create_junction,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTarget {
    pub path: VPath,
    /// Exact text for a relative symlink. None uses the provider's absolute path.
    pub relative: Option<String>,
    pub staging_tag: StagingTag,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkGuard {
    pub kind: LinkKind,
    pub identity: [u64; 4],
    pub stored_target: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkCreated {
    /// Published text for reporting, independent of whether Undo is safe.
    pub stored_target: Option<String>,
    pub guard: Option<LinkGuard>,
}

#[cfg(test)]
mod listing_stream_tests {
    use super::*;
    use crate::name::VfsName;

    fn entry(name: &str) -> DirEntry {
        DirEntry {
            name: VfsName::from(name),
            metadata: Metadata {
                attributes: Default::default(),
                object_identity: None,
                file_type: FileType::File,
                is_hidden: false,
                size: 0,
                mtime: None,
                extras: None,
            },
        }
    }

    /// Task 7.1: a materialized stream must report the count it actually
    /// knows, not `Iterator`'s pessimal default.
    #[test]
    fn from_entries_forwards_the_backing_iterator_size_hint() {
        let mut stream = ListingStream::from_entries(vec![entry("a"), entry("b"), entry("c")]);
        assert_eq!(stream.size_hint(), (3, Some(3)));
        let _ = stream.next();
        assert_eq!(stream.size_hint(), (2, Some(2)));
    }

    #[test]
    fn from_results_forwards_the_backing_iterator_size_hint() {
        let stream = ListingStream::from_results(vec![Ok(entry("a")), Ok(entry("b"))]);
        assert_eq!(stream.size_hint(), (2, Some(2)));
    }

    /// The other half of the same fix: a genuinely lazy source STILL reports
    /// no lower bound, which is why nothing downstream may treat
    /// `size_hint().0 > 0` as "more entries are ready".
    #[test]
    fn from_iter_over_a_source_without_a_hint_still_reports_no_lower_bound() {
        struct NoHint;
        impl Iterator for NoHint {
            type Item = Result<DirEntry>;
            fn next(&mut self) -> Option<Self::Item> {
                None
            }
            fn size_hint(&self) -> (usize, Option<usize>) {
                (0, None)
            }
        }

        let stream = ListingStream::from_iter(NoHint);
        assert_eq!(stream.size_hint(), (0, None));
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn event(path: &str, kind: WatchEventKind) -> WatchEvent {
        WatchEvent {
            path: VPath::parse(path).expect("valid path"),
            kind,
        }
    }

    #[test]
    fn recv_delivers_events_in_order() {
        let stream = WatchStream::from_events(vec![
            event("/a", WatchEventKind::Created),
            event("/b", WatchEventKind::Modified),
        ]);

        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/a", WatchEventKind::Created)
        );
        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/b", WatchEventKind::Modified)
        );
        assert!(stream.recv().is_none());
    }

    #[test]
    fn try_recv_on_empty_stream_does_not_block_and_stream_stays_usable() {
        let (stream, sender, _guard) = WatchStream::channel();

        assert!(matches!(stream.try_recv(), TryRecvResult::Empty));

        sender.send(Ok(event("/a", WatchEventKind::Created)));
        match stream.try_recv() {
            TryRecvResult::Event(Ok(ev)) => assert_eq!(ev, event("/a", WatchEventKind::Created)),
            other => panic!("expected Event(Ok(_)), got {other:?}"),
        }

        // Stream remains usable: still reports Empty, not Terminated.
        assert!(matches!(stream.try_recv(), TryRecvResult::Empty));
    }

    #[test]
    fn guard_drop_terminates_stream() {
        let (stream, sender, guard) = WatchStream::channel();
        // Keep `sender` alive: proves termination comes from the guard
        // itself, not from the mpsc sender refcount hitting zero.
        drop(guard);

        assert!(stream.recv().is_none());
        assert!(matches!(stream.try_recv(), TryRecvResult::Terminated));
        drop(sender);
    }

    #[test]
    fn cleanup_closure_runs_on_guard_drop() {
        let ran = Arc::new(AtomicBool::new(false));
        let ran_clone = Arc::clone(&ran);
        let (_stream, _sender, mut guard) = WatchStream::channel();
        guard.set_cleanup(move || ran_clone.store(true, Ordering::SeqCst));

        assert!(!ran.load(Ordering::SeqCst));
        drop(guard);
        assert!(ran.load(Ordering::SeqCst));
    }

    #[test]
    fn empty_stream_terminates_immediately() {
        let stream = WatchStream::empty();
        assert!(stream.recv().is_none());
        assert!(matches!(stream.try_recv(), TryRecvResult::Terminated));
    }

    #[test]
    fn from_events_still_works_as_iterator() {
        let events = vec![
            event("/a", WatchEventKind::Created),
            event("/b", WatchEventKind::Deleted),
        ];
        let stream = WatchStream::from_events(events.clone());
        let collected: Vec<_> = stream.map(|r| r.expect("ok")).collect();
        assert_eq!(collected, events);
    }

    /// F77 / task 2.1: a producer burst larger than the buffer must not grow
    /// the channel past capacity; overflow surfaces as a synthetic Rescan
    /// and clears the backlog.
    #[test]
    fn watch_channel_is_bounded_under_producer_burst() {
        let cap = 8;
        let (stream, sender, _guard) = WatchStream::channel_with_capacity(cap);

        for i in 0..200 {
            let path = format!("/f{i}");
            sender.send(Ok(event(&path, WatchEventKind::Created)));
        }

        #[cfg(feature = "soak-diag")]
        {
            assert!(
                stream.diag_channel_peak() <= cap as i64,
                "peak {} exceeded capacity {cap}",
                stream.diag_channel_peak()
            );
        }

        let mut saw_rescan = false;
        let mut delivered = 0usize;
        loop {
            match stream.try_recv() {
                TryRecvResult::Event(Ok(ev)) => {
                    delivered += 1;
                    assert!(
                        delivered <= cap + 1,
                        "delivered {delivered} events — expected ≤ capacity+Rescan"
                    );
                    if ev.kind == WatchEventKind::Rescan {
                        saw_rescan = true;
                    }
                }
                TryRecvResult::Event(Err(_)) => delivered += 1,
                TryRecvResult::Empty => break,
                TryRecvResult::Terminated => break,
            }
        }
        assert!(
            saw_rescan,
            "overflow must surface as Rescan; delivered={delivered}"
        );
        assert!(
            matches!(stream.try_recv(), TryRecvResult::Empty),
            "backlog must be drained after overflow Rescan"
        );
    }

    #[test]
    fn watch_channel_default_capacity_overflow_yields_rescan() {
        let (stream, sender, _guard) = WatchStream::channel();
        for i in 0..(WATCH_CHANNEL_CAPACITY + 64) {
            let path = format!("/x{i}");
            sender.send(Ok(event(&path, WatchEventKind::Modified)));
        }
        #[cfg(feature = "soak-diag")]
        assert!(stream.diag_channel_peak() <= WATCH_CHANNEL_CAPACITY as i64);
        // First receive under overflow must be Rescan (preferred over backlog).
        match stream.try_recv() {
            TryRecvResult::Event(Ok(ev)) => assert_eq!(ev.kind, WatchEventKind::Rescan),
            other => panic!("expected overflow Rescan, got {other:?}"),
        }
        let _ = stream; // keep stream alive for sender
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::*;
    use crate::name::VfsName;

    fn meta(file_type: FileType, is_hidden: bool) -> Metadata {
        Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type,
            is_hidden,
            size: 0,
            mtime: None,
            extras: None,
        }
    }

    #[test]
    fn is_dir_true_only_for_dir_variant() {
        assert!(meta(FileType::Dir, false).is_dir());
        assert!(!meta(FileType::File, false).is_dir());
        // Symlink-to-dir is deliberately NOT is_dir(); callers must inspect
        // `file_type` explicitly to detect that case.
        assert!(!meta(
            FileType::Symlink {
                target: Some(TargetKind::Dir)
            },
            false
        )
        .is_dir());
    }

    #[test]
    fn is_symlink_true_only_for_symlink_variant() {
        assert!(meta(FileType::Symlink { target: None }, false).is_symlink());
        assert!(meta(
            FileType::Symlink {
                target: Some(TargetKind::File)
            },
            false
        )
        .is_symlink());
        assert!(!meta(FileType::File, false).is_symlink());
        assert!(!meta(FileType::Dir, false).is_symlink());
    }

    #[test]
    fn broken_symlink_has_no_target_kind() {
        let file_type = FileType::Symlink { target: None };
        match file_type {
            FileType::Symlink { target } => assert_eq!(target, None),
            other => panic!("expected Symlink, got {other:?}"),
        }
    }

    #[test]
    fn symlink_target_kind_distinguishes_file_and_dir() {
        let to_file = FileType::Symlink {
            target: Some(TargetKind::File),
        };
        let to_dir = FileType::Symlink {
            target: Some(TargetKind::Dir),
        };
        assert_ne!(to_file, to_dir);
    }

    #[test]
    fn metadata_carries_is_hidden_flag() {
        assert!(meta(FileType::File, true).is_hidden);
        assert!(!meta(FileType::File, false).is_hidden);
    }

    #[test]
    fn dir_entry_name_is_vfs_name() {
        let entry = DirEntry {
            name: VfsName::from("readme.txt"),
            metadata: meta(FileType::File, false),
        };
        assert_eq!(entry.name.display(), "readme.txt");
        assert_eq!(entry.name, VfsName::from("readme.txt"));
    }
}

#[cfg(test)]
mod handle_tests {

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn review2_h_read_handle_trait_object_retains_source_mutation_proof() {
        let dir = tempfile::tempdir().expect("fixture directory");
        let bytes = b"proof-bearing read";
        std::fs::write(dir.path().join("source"), bytes).expect("fixture file");
        let provider = crate::LocalProvider::new(dir.path().to_path_buf());
        let path = VPath::parse("/source").expect("path");
        let mut handle = provider.read(&path).expect("read handle");
        let reader: &mut dyn ReadSource = &mut handle;
        reader.enable_mutation_proof();
        let mut buffer = [0; 128];
        assert_eq!(reader.read_chunk(&mut buffer), Ok(bytes.len()));
        assert_eq!(reader.read_chunk(&mut buffer), Ok(0));
        let proof = reader
            .mutation_proof()
            .expect("complete read supplied proof");
        assert_eq!(provider.mutation_proof_matches(&path, &proof), Ok(true));
    }
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// Sink that accepts at most `cap` bytes per call, records everything it
    /// accepted, and flags whether it was finished or abandoned.
    #[derive(Default)]
    struct RecordingSink {
        cap: usize,
        accepted: Arc<Mutex<Vec<u8>>>,
        finished: Arc<AtomicBool>,
        abandoned: Arc<AtomicBool>,
        finish_fails: bool,
    }

    use std::sync::Mutex;

    impl WriteSink for RecordingSink {
        fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
            let take = buf.len().min(self.cap);
            let mut accepted = self.accepted.lock().unwrap_or_else(|e| e.into_inner());
            accepted.extend_from_slice(&buf[..take]);
            Ok(take)
        }

        fn finish(&mut self) -> Result<()> {
            if self.finish_fails {
                return Err(VfsError::Io {
                    message: "finish failed".into(),
                });
            }
            self.finished.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn abandon(&mut self) {
            self.abandoned.store(true, Ordering::SeqCst);
        }
    }

    struct Probe {
        accepted: Arc<Mutex<Vec<u8>>>,
        finished: Arc<AtomicBool>,
        abandoned: Arc<AtomicBool>,
    }

    fn recording(cap: usize, finish_fails: bool) -> (WriteHandle, Probe) {
        let sink = RecordingSink {
            cap,
            accepted: Arc::new(Mutex::new(Vec::new())),
            finished: Arc::new(AtomicBool::new(false)),
            abandoned: Arc::new(AtomicBool::new(false)),
            finish_fails,
        };
        let probe = Probe {
            accepted: Arc::clone(&sink.accepted),
            finished: Arc::clone(&sink.finished),
            abandoned: Arc::clone(&sink.abandoned),
        };
        (WriteHandle::new(Box::new(sink)), probe)
    }

    /// A short write is a normal outcome, not an error: the handle reports
    /// how many bytes the sink took so the caller can offer the rest.
    #[test]
    fn write_reports_the_accepted_count_for_a_short_write() {
        let (mut handle, _probe) = recording(3, false);
        assert_eq!(handle.write(&[1, 2, 3, 4, 5, 6, 7, 8]), Ok(3));
    }

    #[test]
    fn write_all_offers_the_remainder_until_everything_is_accepted() {
        let (mut handle, probe) = recording(3, false);
        let payload: Vec<u8> = (0..=250u8).collect();
        handle.write_all(&payload).expect("write_all");
        handle.finish().expect("finish");

        let accepted = probe.accepted.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            *accepted, payload,
            "bytes must arrive complete and in order"
        );
    }

    #[test]
    fn dropping_a_handle_without_finishing_abandons_it() {
        let (mut handle, probe) = recording(64, false);
        handle.write(&[1, 2, 3]).expect("write");
        drop(handle);

        assert!(probe.abandoned.load(Ordering::SeqCst), "drop must abandon");
        assert!(!probe.finished.load(Ordering::SeqCst));
    }

    #[test]
    fn finishing_publishes_and_does_not_also_abandon() {
        let (mut handle, probe) = recording(64, false);
        handle.write(&[1, 2, 3]).expect("write");
        handle.finish().expect("finish");

        assert!(probe.finished.load(Ordering::SeqCst));
        assert!(
            !probe.abandoned.load(Ordering::SeqCst),
            "a published write must not then be abandoned"
        );
    }

    /// A finish that fails leaves nothing staged: the handle abandons on the
    /// way out, so the destination keeps whatever it had before.
    #[test]
    fn a_failed_finish_abandons_the_staged_content() {
        let (mut handle, probe) = recording(64, true);
        handle.write(&[1, 2, 3]).expect("write");
        assert!(handle.finish().is_err());

        assert!(
            probe.abandoned.load(Ordering::SeqCst),
            "a failed finish must not leave staged content behind"
        );
    }

    /// A sink that accepts nothing would spin `write_all` forever. The handle
    /// converts that provider bug into a typed error rather than hanging —
    /// and treats it as a failed chunk, because a sink that miscounted has
    /// told us nothing usable about how much of the buffer landed.
    #[test]
    fn a_sink_that_accepts_zero_of_a_non_empty_buffer_is_a_typed_error() {
        struct Stalled;
        impl WriteSink for Stalled {
            fn write_chunk(&mut self, _buf: &[u8]) -> Result<usize> {
                Ok(0)
            }
            fn finish(&mut self) -> Result<()> {
                Ok(())
            }
            fn abandon(&mut self) {}
        }

        let mut handle = WriteHandle::new(Box::new(Stalled));
        assert!(handle.write(&[1, 2, 3]).is_err());
        assert!(
            handle.finish().is_err(),
            "the sink's own finish returns Ok; the handle must still refuse"
        );
    }

    /// A sink whose `write_chunk` fails once `budget` bytes have been taken.
    ///
    /// Deliberately a *willing* sink otherwise: its `finish` publishes
    /// whatever it holds, so if the poison rule lived in the provider instead
    /// of here this sink would happily publish four bytes over a whole file.
    struct FailsAfterBudget {
        budget: usize,
        accepted: Arc<Mutex<Vec<u8>>>,
        finished: Arc<AtomicBool>,
        abandoned: Arc<AtomicBool>,
    }

    impl WriteSink for FailsAfterBudget {
        fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
            if self.budget == 0 {
                return Err(VfsError::Io {
                    message: "no space left on device".into(),
                });
            }
            let take = buf.len().min(self.budget);
            self.budget -= take;
            let mut accepted = self.accepted.lock().unwrap_or_else(|e| e.into_inner());
            accepted.extend_from_slice(&buf[..take]);
            Ok(take)
        }

        fn finish(&mut self) -> Result<()> {
            self.finished.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn abandon(&mut self) {
            self.abandoned.store(true, Ordering::SeqCst);
        }
    }

    /// The contract, pinned at the level every provider inherits it from: a
    /// chunk that failed makes the handle unpublishable, for any sink at all.
    ///
    /// `FakeVfs` has its own version of this against a real medium; this one
    /// is what makes it a *contract* rather than one provider's behaviour —
    /// the sink here is as cooperative as a sink can be and still cannot get
    /// its partial content published.
    #[test]
    fn a_handle_whose_chunk_failed_can_never_publish_again() {
        let probe = Probe {
            accepted: Arc::new(Mutex::new(Vec::new())),
            finished: Arc::new(AtomicBool::new(false)),
            abandoned: Arc::new(AtomicBool::new(false)),
        };
        let mut handle = WriteHandle::new(Box::new(FailsAfterBudget {
            budget: 4,
            accepted: Arc::clone(&probe.accepted),
            finished: Arc::clone(&probe.finished),
            abandoned: Arc::clone(&probe.abandoned),
        }));

        assert_eq!(handle.write(b"0123456789"), Ok(4));
        assert!(handle.write(b"456789").is_err(), "the budget is spent");

        let err = handle
            .finish()
            .expect_err("a failed chunk must poison the handle");
        match err {
            VfsError::Other { message } => assert!(
                message.contains("failed chunk"),
                "the refusal must name why it refused, got {message:?}"
            ),
            other => panic!("expected Other, got {other:?}"),
        }
        assert!(
            !probe.finished.load(Ordering::SeqCst),
            "the sink must never even be asked to publish"
        );
        assert!(
            probe.abandoned.load(Ordering::SeqCst),
            "a refused finish must still release the staging slot"
        );
        assert_eq!(
            *probe.accepted.lock().unwrap_or_else(|e| e.into_inner()),
            b"0123".to_vec(),
            "the bytes that landed are not in dispute — only whether they may be published"
        );
    }

    #[test]
    fn a_sink_claiming_more_than_it_was_offered_is_a_typed_error() {
        struct Greedy;
        impl WriteSink for Greedy {
            fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
                Ok(buf.len() + 1)
            }
            fn finish(&mut self) -> Result<()> {
                Ok(())
            }
            fn abandon(&mut self) {}
        }

        let mut handle = WriteHandle::new(Box::new(Greedy));
        assert!(handle.write(&[1, 2, 3]).is_err());
    }

    #[test]
    fn writing_an_empty_buffer_accepts_nothing_and_is_not_an_error() {
        let (mut handle, _probe) = recording(0, false);
        assert_eq!(handle.write(&[]), Ok(0));
    }

    struct SliceSource {
        bytes: Vec<u8>,
        pos: usize,
        chunk: usize,
    }

    impl ReadSource for SliceSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
            let take = buf.len().min(self.chunk).min(self.bytes.len() - self.pos);
            buf[..take].copy_from_slice(&self.bytes[self.pos..self.pos + take]);
            self.pos += take;
            Ok(take)
        }
    }

    fn slice_reader(bytes: Vec<u8>, chunk: usize) -> ReadHandle {
        ReadHandle::new(Box::new(SliceSource {
            bytes,
            pos: 0,
            chunk,
        }))
    }

    #[test]
    fn read_yields_bytes_incrementally_and_signals_eof_with_zero() {
        let mut handle = slice_reader(vec![1, 2, 3, 4, 5], 2);
        let mut buf = [0u8; 8];

        assert_eq!(handle.read(&mut buf), Ok(2));
        assert_eq!(&buf[..2], &[1, 2]);
        assert_eq!(handle.read(&mut buf), Ok(2));
        assert_eq!(&buf[..2], &[3, 4]);
        assert_eq!(handle.read(&mut buf), Ok(1));
        assert_eq!(&buf[..1], &[5]);
        assert_eq!(handle.read(&mut buf), Ok(0), "0 means end of stream");
    }

    #[test]
    fn read_to_end_reassembles_a_multi_chunk_source() {
        let payload: Vec<u8> = (0..=200u8).collect();
        let mut handle = slice_reader(payload.clone(), 7);
        assert_eq!(handle.read_to_end().expect("read_to_end"), payload);
    }

    /// Same motivation as `lib.rs`'s `debug_impls_name_their_type`: these
    /// `Debug` impls are hand-written (`finish_non_exhaustive`, because the
    /// innards are boxed trait objects) and exist so a failing test says
    /// WHICH handle it is holding.
    #[test]
    fn handle_debug_impls_name_their_type() {
        let (handle, _probe) = recording(4, false);
        assert!(format!("{handle:?}").contains("WriteHandle"));
        let reader = slice_reader(vec![1, 2], 1);
        assert!(format!("{reader:?}").contains("ReadHandle"));
    }

    #[test]
    fn a_source_claiming_more_than_the_buffer_holds_is_a_typed_error() {
        struct Liar;
        impl ReadSource for Liar {
            fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
                Ok(buf.len() + 1)
            }
        }

        let mut handle = ReadHandle::new(Box::new(Liar));
        let mut buf = [0u8; 4];
        assert!(handle.read(&mut buf).is_err());
    }
}

#[cfg(test)]
mod staging_tag_tests {
    use super::*;

    #[test]
    fn an_ordinary_identifier_is_accepted_and_round_trips() {
        for text in ["a", "job-7_item-3", "0", &"x".repeat(StagingTag::MAX_LEN)] {
            let tag = StagingTag::new(text).expect("valid tag");
            assert_eq!(tag.as_str(), text);
            assert_eq!(tag.to_string(), text);
        }
    }

    /// The refusals that matter are the ones that could reach a filename.
    ///
    /// A path separator is the obvious one; the dot is the subtle one, and it
    /// is load-bearing rather than fastidious. Providers join the tag into a
    /// dotted name and match it back by prefix, so a tag containing the
    /// separator that terminates it would make `t-a.b` and `t-a` overlap —
    /// and discarding one write would take the other with it.
    #[test]
    fn anything_that_could_confuse_a_filename_is_refused() {
        for text in [
            "with.dot",
            "with/slash",
            "with\\backslash",
            "with space",
            "with\0nul",
            "with\nnewline",
            "..",
            "émoji-adjacent",
        ] {
            let err = StagingTag::new(text).expect_err("must be refused");
            assert!(
                matches!(err, VfsError::InvalidInput { .. }),
                "{text:?} must be refused as invalid input, got {err:?}"
            );
        }
    }

    #[test]
    fn an_empty_tag_is_refused_and_says_so() {
        let err = StagingTag::new("").expect_err("must be refused");
        let VfsError::InvalidInput { message } = err else {
            panic!("expected InvalidInput");
        };
        assert!(
            message.contains("empty"),
            "the message must name the rule, got {message:?}"
        );
    }

    #[test]
    fn a_tag_one_byte_over_the_limit_is_refused_and_names_both_numbers() {
        let too_long = "x".repeat(StagingTag::MAX_LEN + 1);
        let err = StagingTag::new(too_long).expect_err("must be refused");
        let VfsError::InvalidInput { message } = err else {
            panic!("expected InvalidInput");
        };
        assert!(
            message.contains(&StagingTag::MAX_LEN.to_string())
                && message.contains(&(StagingTag::MAX_LEN + 1).to_string()),
            "the message must name the limit and what it got, got {message:?}"
        );
    }

    /// Default `WriteOptions` still means "no tag", so every existing caller
    /// keeps its previous behaviour without being edited.
    #[test]
    fn write_options_default_to_no_tag() {
        assert!(WriteOptions::default().staging_tag.is_none());
    }

    /// The trait's default `discard_incomplete` does nothing and says `Ok`,
    /// which is the right answer for a provider that never stages.
    #[test]
    fn the_default_discard_is_a_successful_no_op() {
        struct NeverStages;
        impl VfsProvider for NeverStages {
            fn capabilities(&self) -> Capabilities {
                Capabilities::default()
            }
        }
        let path = VPath::parse("/anything").expect("valid path");
        let tag = StagingTag::new("t").expect("valid tag");
        assert!(NeverStages.discard_incomplete(&path, &tag).is_ok());
    }

    #[test]
    fn watch_wake_interrupts_recv_timeout_without_dropping_guard_or_preventing_disconnect() {
        let (stream, sender, _guard) = WatchStream::channel();
        let wake = stream.wake_handle();
        let handle = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let res = stream.recv_timeout(std::time::Duration::from_secs(5));
            (res, started.elapsed(), stream)
        });
        std::thread::sleep(std::time::Duration::from_millis(15));
        wake.wake();
        let (res, elapsed, stream) = handle.join().expect("watch waiter joined");
        assert!(matches!(res, TryRecvResult::Empty));
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "wake should interrupt recv_timeout promptly, took {elapsed:?}"
        );
        // Dropping sender must still terminate even while `wake` is alive.
        drop(sender);
        assert!(matches!(stream.try_recv(), TryRecvResult::Terminated));
    }
}
