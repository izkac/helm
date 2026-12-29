//! The cases themselves, and the shared assertions they are built from.
//!
//! Every case asserts an **observable consequence** — what a listing shows,
//! what bytes a read returns, what `metadata` reports — never that a method was
//! reached. Each one also plants something it must not disturb, because a case
//! whose only assertion is "the directory is still empty" passes just as
//! happily against a provider that does nothing at all.
//!
//! Cases return a [`Verdict`] rather than panicking: the runner collects every
//! outcome so one failure never hides the next, and a case with nothing to
//! assert reports a skip carrying its reason instead of vanishing.

use std::ffi::OsStr;

use quickthorn_vfs::{
    DeleteMode, FastCopyOptions, FastCopyProgress, GuardedDeleteOutcome, ListOptions, Metadata,
    RenameOptions, Result as VfsResult, SetAttributesRequest, StagingTag, UndoBackupTag, VPath,
    VfsError, VfsProvider, WriteOptions,
};

use super::{Capability, CaseSensitivity, Expectations, RenameOverExisting};

/// How a case ended when it did not simply pass.
pub(super) enum Verdict {
    /// The case had nothing to assert against this provider, and says why.
    Skip(String),
    /// The provider's behaviour contradicted the contract.
    Fail(String),
}

/// A case's return type. `?` on any `Result<_, String>` inside a case body
/// therefore ends it as a failure carrying that message.
pub(super) type CaseResult = Result<(), Verdict>;

impl From<String> for Verdict {
    fn from(detail: String) -> Self {
        Self::Fail(detail)
    }
}

/// One conformance case: what it is called, which requirement it discharges,
/// and which capability flags it needs before it has anything to assert.
#[derive(Debug)]
pub struct Case {
    name: &'static str,
    requirement: &'static str,
    requires: &'static [Capability],
    run: fn(&dyn VfsProvider, &Expectations) -> CaseResult,
}

impl Case {
    /// The case's name, stable enough for a caller to assert on.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The `vfs-write` requirement this case discharges.
    pub fn requirement(&self) -> &'static str {
        self.requirement
    }

    /// Flags that must be true before this case has anything to assert. A
    /// missing one produces a reported skip naming it, never a silent pass.
    pub fn requires(&self) -> &'static [Capability] {
        self.requires
    }

    pub(super) fn invoke(&self, provider: &dyn VfsProvider, expect: &Expectations) -> CaseResult {
        (self.run)(provider, expect)
    }
}

// ------------------------------------------------------ case-body plumbing ---

/// End the case as a failure with a formatted message.
macro_rules! fail {
    ($($arg:tt)*) => {
        return Err(Verdict::Fail(format!($($arg)*)))
    };
}

/// End the case as a reported skip with a formatted reason.
macro_rules! skip {
    ($($arg:tt)*) => {
        return Err(Verdict::Skip(format!($($arg)*)))
    };
}

/// Fail the case unless `$cond` holds.
macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => {
        if !($cond) {
            return Err(Verdict::Fail(format!($($arg)*)));
        }
    };
}

/// Fail the case unless the two sides are equal, reporting both.
macro_rules! ensure_eq {
    ($left:expr, $right:expr, $($arg:tt)*) => {{
        let left = $left;
        let right = $right;
        if left != right {
            return Err(Verdict::Fail(format!(
                "{}\n         actual:   {left:?}\n         expected: {right:?}",
                format_args!($($arg)*)
            )));
        }
    }};
}

fn vp(path: &str) -> Result<VPath, String> {
    VPath::parse(path).map_err(|err| format!("harness bug: cannot parse {path:?}: {err}"))
}

fn root() -> Result<VPath, String> {
    vp("/")
}

/// A deterministic payload that is neither all-zero nor a repeated byte.
///
/// Both of those would be matched by accident: a provider that fabricates
/// content of the right length — zeroes for a declared size, or the same byte
/// everywhere — passes a comparison against them while holding none of the
/// caller's data. `tests/conformance.rs` registers exactly such a provider and
/// pins the set of cases it must fail, so flattening this pattern removes
/// cases from that set and fails the test rather than passing quietly.
fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

/// Names in `dir`'s listing, **sorted**.
///
/// Sorted because listing order is not part of the write-side contract (see
/// the module docs on [`super`]); comparing raw order would fail a conformant
/// provider over something the contract has no opinion about.
fn listing(provider: &dyn VfsProvider, dir: &VPath) -> Result<Vec<String>, String> {
    let stream = provider
        .list(dir, ListOptions::default())
        .map_err(|err| format!("list({}) must succeed, got {err:?}", dir.display()))?;
    let mut names = Vec::new();
    for item in stream {
        let entry =
            item.map_err(|err| format!("entry in list({}) failed: {err:?}", dir.display()))?;
        names.push(entry.name.display());
    }
    names.sort();
    Ok(names)
}

fn read_file(provider: &dyn VfsProvider, path: &VPath) -> Result<Vec<u8>, String> {
    provider
        .read(path)
        .map_err(|err| format!("read({}) must open, got {err:?}", path.display()))?
        .read_to_end()
        .map_err(|err| format!("read({}) must drain, got {err:?}", path.display()))
}

fn write_file(provider: &dyn VfsProvider, path: &VPath, bytes: &[u8]) -> Result<(), String> {
    let mut handle = provider
        .write(path, WriteOptions::default())
        .map_err(|err| format!("write({}) must open, got {err:?}", path.display()))?;
    handle.write_all(bytes).map_err(|err| {
        format!(
            "write({}) must accept its bytes, got {err:?}",
            path.display()
        )
    })?;
    handle
        .finish()
        .map_err(|err| format!("write({}) must publish, got {err:?}", path.display()))
}

fn mkdir(provider: &dyn VfsProvider, path: &VPath) -> Result<(), String> {
    provider
        .mkdir(path)
        .map_err(|err| format!("mkdir({}) must succeed, got {err:?}", path.display()))
}

fn metadata(provider: &dyn VfsProvider, path: &VPath) -> Result<Metadata, String> {
    provider
        .metadata(path)
        .map_err(|err| format!("metadata({}) must succeed, got {err:?}", path.display()))
}

/// Compare byte payloads without spilling either of them into the report.
fn ensure_bytes_eq(what: &str, actual: &[u8], expected: &[u8]) -> Result<(), String> {
    if actual == expected {
        return Ok(());
    }
    let first_difference = actual
        .iter()
        .zip(expected)
        .position(|(a, b)| a != b)
        .map(|offset| format!(", first differing byte at offset {offset}"))
        .unwrap_or_default();
    Err(format!(
        "{what}: got {} bytes, expected {}{first_difference}",
        actual.len(),
        expected.len()
    ))
}

/// The [`VfsError`] variant's name.
///
/// An exhaustive match on purpose: adding a variant without deciding whether
/// the suite asserts it should fail to compile here rather than quietly widen
/// what counts as "the right error".
fn err_variant(err: &VfsError) -> &'static str {
    match err {
        VfsError::Unsupported { .. } => "Unsupported",
        VfsError::NotFound { .. } => "NotFound",
        VfsError::AccessDenied { .. } => "AccessDenied",
        VfsError::Tls { .. } => "Tls",
        VfsError::AuthenticationFailed { .. } => "AuthenticationFailed",
        VfsError::AlreadyExists { .. } => "AlreadyExists",
        VfsError::DirectoryNotEmpty { .. } => "DirectoryNotEmpty",
        VfsError::NotADirectory { .. } => "NotADirectory",
        VfsError::IsADirectory { .. } => "IsADirectory",
        VfsError::LinkRefused { .. } => "LinkRefused",
        VfsError::PathTraversal { .. } => "PathTraversal",
        VfsError::NotRegularFile { .. } => "NotRegularFile",
        VfsError::CrossDevice { .. } => "CrossDevice",
        VfsError::FastCopyFallback { .. } => "FastCopyFallback",
        VfsError::InvalidInput { .. } => "InvalidInput",
        VfsError::Other { .. } => "Other",
        VfsError::Io { .. } => "Io",
        VfsError::NoMount { .. } => "NoMount",
        VfsError::ArchivePasswordRequired { .. } => "ArchivePasswordRequired",
        VfsError::ArchivePasswordRejected { .. } => "ArchivePasswordRejected",
        VfsError::ArchiveEncryptionUnsupported { .. } => "ArchiveEncryptionUnsupported",
        VfsError::ArchiveIndexLimit { .. } => "ArchiveIndexLimit",
        VfsError::ArchiveNeedsLocalFile { .. } => "ArchiveNeedsLocalFile",
        VfsError::HostKeyUntrusted { .. } => "HostKeyUntrusted",
        VfsError::HostKeyMismatch { .. } => "HostKeyMismatch",
        VfsError::SourceChanged { .. } => "SourceChanged",
        VfsError::VerifyMismatch { .. } => "VerifyMismatch",
        VfsError::PrivilegeRequired { .. } => "PrivilegeRequired",
        VfsError::StaleLink { .. } => "StaleLink",
        VfsError::VerifyUnreadable { .. } => "VerifyUnreadable",
        VfsError::Unavailable { .. } => "Unavailable",
    }
}

/// Fail unless `outcome` is the exact typed error variant the contract names.
///
/// Only the variant — not the path string it carries. The trait specifies
/// which error each failure returns; it does not specify whether, say, a
/// `NotADirectory` names the offending component or the whole path, and a
/// suite that asserted the unspecified half would fail conformant providers.
fn expect_err<T: std::fmt::Debug>(
    what: &str,
    outcome: VfsResult<T>,
    expected: &'static str,
) -> Result<(), String> {
    match outcome {
        Ok(value) => Err(format!("{what}: expected {expected}, got Ok({value:?})")),
        Err(err) if err_variant(&err) == expected => Ok(()),
        Err(err) => Err(format!("{what}: expected {expected}, got {err:?}")),
    }
}

fn expect_ok<T>(what: &str, outcome: VfsResult<T>) -> Result<T, String> {
    outcome.map_err(|err| format!("{what} must succeed, got {err:?}"))
}

// ------------------------------------------------------------ requirements ---

const REQ_STREAMING: &str = "vfs-write / Write and read are streaming handles";
const REQ_ATOMIC: &str = "vfs-write / A destination is never observable before it is complete";
const REQ_CAPABILITIES: &str = "vfs-write / Capability flags are obligations";
const REQ_SEMANTICS: &str =
    "vfs-write / Directory creation, deletion and rename semantics are specified";
const REQ_ONE_SUITE: &str = "vfs-write / One conformance suite covers every implementation";
const REQ_STAGING_TAG: &str =
    "vfs-write / A caller may tag a write so its staging artefact can be found again";
const REQ_DISCARD: &str =
    "vfs-write / A provider can discard an incomplete write it was told to expect";
const REQ_FAST_COPY: &str = "vfs-write / Fast copy obeys the staged write contract";
const REQ_MUTATION_PROOF: &str =
    "vfs-provider / Providers expose safe mutation proofs when available";
const REQ_UNDO_BACKUP: &str = "vfs-provider / Undo backups are hidden and addressed by exact tag";
const REQ_NO_REPLACE: &str = "vfs-write / A caller can forbid publication from replacing an entry";

/// Build a tag or fail the case: an invalid tag here is a harness bug, not a
/// provider defect, and saying so keeps the two apart in a failure report.
fn tag(text: &str) -> Result<StagingTag, String> {
    StagingTag::new(text)
        .map_err(|err| format!("harness bug: {text:?} is not a valid tag: {err:?}"))
}

fn undo_tag(text: &str) -> Result<UndoBackupTag, String> {
    UndoBackupTag::new(text)
        .map_err(|err| format!("harness bug: {text:?} is not a valid undo tag: {err:?}"))
}

// ----------------------------------------------- mutation proof & undo backup ---

fn same_size_file_edit_invalidates_a_mutation_proof(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/proof.txt")?;
    let before = b"first bytes";
    let after = b"other bytes";
    ensure_eq!(
        before.len(),
        after.len(),
        "harness bug: the replacement must have the same size"
    );
    write_file(provider, &path, before)?;
    let proof = expect_ok(
        "capturing a file mutation proof",
        provider.capture_mutation_proof(&path),
    )?;

    write_file(provider, &path, after)?;

    ensure!(
        !expect_ok(
            "comparing a proof after a same-size rewrite",
            provider.mutation_proof_matches(&path, &proof),
        )?,
        "a same-size content edit must make the old proof stale"
    );
    Ok(())
}

fn directory_child_set_mutation_invalidates_a_mutation_proof(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dir = vp("/proof-dir")?;
    mkdir(provider, &dir)?;
    let proof = expect_ok(
        "capturing a directory mutation proof",
        provider.capture_mutation_proof(&dir),
    )?;

    write_file(provider, &vp("/proof-dir/new-child.txt")?, b"child")?;

    ensure!(
        !expect_ok(
            "comparing a directory proof after adding a direct child",
            provider.mutation_proof_matches(&dir, &proof),
        )?,
        "a direct child-set change must make the directory proof stale"
    );
    Ok(())
}

fn guarded_delete_refuses_stale_state_and_preserves_changed_bytes(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/guarded.txt")?;
    let original = b"old bytes";
    let changed = b"new bytes";
    ensure_eq!(
        original.len(),
        changed.len(),
        "harness bug: stale-state fixture must keep its size"
    );
    write_file(provider, &path, original)?;
    let proof = expect_ok(
        "capturing the pre-edit proof",
        provider.capture_mutation_proof(&path),
    )?;
    let tag = undo_tag("guarded-stale")?;
    write_file(provider, &path, changed)?;

    ensure_eq!(
        expect_ok(
            "guarded delete with a stale proof",
            provider.delete_if_proof_matches(&path, DeleteMode::Single, &proof, &tag),
        )?,
        GuardedDeleteOutcome::Stale,
        "guarded delete must report stale without deleting"
    );
    ensure_bytes_eq(
        "bytes after a refused guarded delete",
        &read_file(provider, &path)?,
        changed,
    )?;
    Ok(())
}

fn guarded_delete_with_a_matching_proof_removes_the_entry(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let doomed = vp("/guarded-delete.txt")?;
    let kept = vp("/guarded-neighbour.txt")?;
    write_file(provider, &doomed, b"delete me")?;
    write_file(provider, &kept, b"keep me")?;
    let proof = expect_ok(
        "capturing the proof for a guarded delete",
        provider.capture_mutation_proof(&doomed),
    )?;
    let tag = undo_tag("guarded-match")?;

    ensure_eq!(
        expect_ok(
            "guarded delete with a matching proof",
            provider.delete_if_proof_matches(&doomed, DeleteMode::Single, &proof, &tag),
        )?,
        GuardedDeleteOutcome::Deleted,
        "a matching proof must report that the entry was deleted"
    );
    expect_err(
        "reading an entry after its guarded delete",
        provider.read(&doomed),
        "NotFound",
    )?;
    ensure_bytes_eq(
        "the neighbour after guarded delete",
        &read_file(provider, &kept)?,
        b"keep me",
    )?;
    Ok(())
}

fn guarded_recursive_directory_delete_is_refused(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dir = vp("/guarded-recursive")?;
    mkdir(provider, &dir)?;
    let proof = expect_ok(
        "capturing the directory proof before recursive refusal",
        provider.capture_mutation_proof(&dir),
    )?;
    let tag = undo_tag("guarded-recursive")?;

    ensure!(
        provider
            .delete_if_proof_matches(&dir, DeleteMode::Recursive, &proof, &tag)
            .is_err(),
        "a direct-child proof must never authorize recursive subtree deletion"
    );
    expect_ok("metadata after recursive refusal", provider.metadata(&dir))?;
    Ok(())
}

fn stashing_and_restoring_a_destination_is_private_and_byte_exact(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/replace.txt")?;
    let bytes = payload(257);
    let tag = undo_tag("journal-one")?;
    write_file(provider, &dest, &bytes)?;

    expect_ok(
        "moving the destination into undo-backup storage",
        provider.stash_undo_backup(&dest, &tag),
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        Vec::<String>::new(),
        "a stashed destination must leave no public entry"
    );
    expect_err(
        "metadata for a stashed destination",
        provider.metadata(&dest),
        "NotFound",
    )?;
    expect_err(
        "read for a stashed destination",
        provider.read(&dest),
        "NotFound",
    )?;

    expect_ok(
        "restoring the exact undo backup",
        provider.restore_undo_backup(&dest, &tag),
    )?;
    ensure_bytes_eq("restored destination", &read_file(provider, &dest)?, &bytes)?;
    Ok(())
}

fn occupied_restore_refuses_without_losing_either_entry(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/occupied.txt")?;
    let original = b"backed up";
    let occupant = b"new owner";
    let tag = undo_tag("journal-occupied")?;
    write_file(provider, &dest, original)?;
    expect_ok(
        "stashing the original destination",
        provider.stash_undo_backup(&dest, &tag),
    )?;
    write_file(provider, &dest, occupant)?;

    expect_err(
        "restoring over an occupied destination",
        provider.restore_undo_backup(&dest, &tag),
        "AlreadyExists",
    )?;
    ensure_bytes_eq(
        "the public occupant after refused restore",
        &read_file(provider, &dest)?,
        occupant,
    )?;

    expect_ok(
        "removing the occupant for a safe retry",
        provider.delete(&dest, DeleteMode::Single),
    )?;
    expect_ok(
        "retrying the retained backup",
        provider.restore_undo_backup(&dest, &tag),
    )?;
    ensure_bytes_eq(
        "the retained backup after retry",
        &read_file(provider, &dest)?,
        original,
    )?;
    Ok(())
}

fn exact_tag_cleanup_preserves_another_backup_and_a_user_lookalike(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/multi.txt")?;
    let lookalike = vp("/.quickthorn-undo-journal-two-multi.txt")?;
    let first = undo_tag("journal-one")?;
    let second = undo_tag("journal-two")?;
    write_file(provider, &lookalike, b"user lookalike")?;
    write_file(provider, &dest, b"first backup")?;
    expect_ok(
        "stashing the first tag",
        provider.stash_undo_backup(&dest, &first),
    )?;
    write_file(provider, &dest, b"second backup")?;
    expect_ok(
        "stashing the second tag",
        provider.stash_undo_backup(&dest, &second),
    )?;

    expect_ok(
        "discarding only the first exact tag",
        provider.discard_undo_backup(&dest, &first),
    )?;
    expect_ok(
        "restoring only the second exact tag",
        provider.restore_undo_backup(&dest, &second),
    )?;
    ensure_bytes_eq(
        "the other tag's restored bytes",
        &read_file(provider, &dest)?,
        b"second backup",
    )?;
    ensure_bytes_eq(
        "the user-created lookalike",
        &read_file(provider, &lookalike)?,
        b"user lookalike",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec![
            ".quickthorn-undo-journal-two-multi.txt".to_owned(),
            "multi.txt".to_owned(),
        ],
        "exact-tag backup calls must not hide or remove a user lookalike"
    );
    Ok(())
}

fn ancestor_rename_carries_exact_backup_ownership(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let restore_parent = vp("/restore-parent")?;
    let restore_nested = vp("/restore-parent/nested")?;
    let restore_dest = vp("/restore-parent/nested/value.bin")?;
    let restore_moved = vp("/restore-moved")?;
    let restore_tag = undo_tag("moved-restore")?;
    mkdir(provider, &restore_parent)?;
    mkdir(provider, &restore_nested)?;
    write_file(provider, &restore_dest, b"restore bytes")?;
    expect_ok(
        "stashing the backup carried by restore ancestor rename",
        provider.stash_undo_backup(&restore_dest, &restore_tag),
    )?;
    expect_ok(
        "renaming the restore ancestor with its private backup",
        provider.rename(&restore_parent, &restore_moved, RenameOptions::default()),
    )?;
    expect_err(
        "restoring while the recorded parent is absent",
        provider.restore_undo_backup(&restore_dest, &restore_tag),
        "NotFound",
    )?;
    expect_ok(
        "renaming the restore ancestor back",
        provider.rename(&restore_moved, &restore_parent, RenameOptions::default()),
    )?;
    expect_ok(
        "restoring through the recorded path after rename back",
        provider.restore_undo_backup(&restore_dest, &restore_tag),
    )?;
    ensure_bytes_eq(
        "restored bytes after ancestor rename round trip",
        &read_file(provider, &restore_dest)?,
        b"restore bytes",
    )?;

    let discard_parent = vp("/discard-parent")?;
    let discard_nested = vp("/discard-parent/nested")?;
    let discard_dest = vp("/discard-parent/nested/value.bin")?;
    let discard_moved = vp("/discard-moved")?;
    let discard_tag = undo_tag("moved-discard")?;
    mkdir(provider, &discard_parent)?;
    mkdir(provider, &discard_nested)?;
    write_file(provider, &discard_dest, b"discard bytes")?;
    expect_ok(
        "stashing the backup carried by discard ancestor rename",
        provider.stash_undo_backup(&discard_dest, &discard_tag),
    )?;
    expect_ok(
        "renaming the discard ancestor with its private backup",
        provider.rename(&discard_parent, &discard_moved, RenameOptions::default()),
    )?;
    expect_ok(
        "discarding by the recorded path while its ancestor is moved",
        provider.discard_undo_backup(&discard_dest, &discard_tag),
    )?;
    expect_ok(
        "renaming the discarded ancestor back",
        provider.rename(&discard_moved, &discard_parent, RenameOptions::default()),
    )?;
    expect_err(
        "restoring an exactly discarded moved backup",
        provider.restore_undo_backup(&discard_dest, &discard_tag),
        "NotFound",
    )?;
    Ok(())
}

fn new_capability_methods_fail_closed_when_flag_is_false(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/unsupported-proof-backup.txt")?;
    let caps = expect_ok(
        "querying capabilities for the safety-method path",
        provider.capabilities_at(&path),
    )?;
    let proof = quickthorn_vfs::MutationProof::new(0, [0; 16]);
    let tag = undo_tag("unsupported-backup")?;

    if !caps.strong_mutation_proof {
        for (method, outcome) in [
            (
                "capture_mutation_proof",
                provider.capture_mutation_proof(&path).map(|_| ()),
            ),
            (
                "mutation_proof_matches",
                provider.mutation_proof_matches(&path, &proof).map(|_| ()),
            ),
            (
                "delete_if_proof_matches",
                provider
                    .delete_if_proof_matches(&path, DeleteMode::Single, &proof, &tag)
                    .map(|_| ()),
            ),
        ] {
            match outcome {
                Err(VfsError::Unsupported { op }) => {
                    ensure_eq!(op, method, "{method} must name the method it refused")
                }
                other => fail!(
                    "{method} must fail closed when strong_mutation_proof is false; got {other:?}"
                ),
            }
        }
    }

    if !caps.undo_backup {
        for (method, outcome) in [
            ("stash_undo_backup", provider.stash_undo_backup(&path, &tag)),
            (
                "restore_undo_backup",
                provider.restore_undo_backup(&path, &tag),
            ),
            (
                "discard_undo_backup",
                provider.discard_undo_backup(&path, &tag),
            ),
        ] {
            match outcome {
                Err(VfsError::Unsupported { op }) => {
                    ensure_eq!(op, method, "{method} must name the method it refused")
                }
                other => {
                    fail!("{method} must fail closed when undo_backup is false; got {other:?}")
                }
            }
        }
    }
    Ok(())
}

// ----------------------------------------------------- staging tag & discard ---
//
// What these cases can and cannot reach is worth stating, because the gap is
// the contract rather than an omission. A staging artefact is by obligation
// invisible through this trait — hidden from `list`, unreachable by `metadata`
// and `read` — so no case here can watch one being created or removed. That
// assertion belongs where the medium itself is visible: `quickthorn-vfs`'s
// `local_write_atomicity.rs` reads the directory with `std::fs` beneath the
// VFS, and `FakeVfs`'s crash tests count staging slots directly.
//
// What every provider owes regardless of whether it stages at all is
// observable, and that is exactly what these four cases pin: a tag changes
// nothing about the published result, discarding what is not there is not an
// error, discarding never touches published content, and discarding one tag
// leaves a concurrent write under another tag able to publish.

fn a_tagged_write_publishes_exactly_what_an_untagged_one_would(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let tagged = vp("/tagged.bin")?;
    let untagged = vp("/untagged.bin")?;
    let bytes = payload(9000);

    let mut handle = expect_ok(
        "write(/tagged.bin) with a staging tag",
        provider.write(
            &tagged,
            WriteOptions {
                staging_tag: Some(tag("case-tagged-write")?),
                ..WriteOptions::default()
            },
        ),
    )?;
    expect_ok("offering bytes to a tagged write", handle.write_all(&bytes))?;
    expect_ok("publishing a tagged write", handle.finish())?;

    write_file(provider, &untagged, &bytes)?;

    ensure_bytes_eq(
        "a tagged write's content",
        &read_file(provider, &tagged)?,
        &bytes,
    )?;
    ensure_eq!(
        metadata(provider, &tagged)?.size,
        bytes.len() as u64,
        "a tagged write must report the same size an untagged one does"
    );
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["tagged.bin".to_owned(), "untagged.bin".to_owned()],
        "the tag must not be observable at the destination: the listing shows \
         the two destinations and nothing else"
    );
    Ok(())
}

fn discarding_an_incomplete_write_that_was_never_started_is_ok(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let absent = vp("/never-written.bin")?;
    let kept = vp("/kept.bin")?;
    write_file(provider, &kept, b"kept")?;

    expect_ok(
        "discard_incomplete for a destination that was never written",
        provider.discard_incomplete(&absent, &tag("case-absent")?),
    )?;

    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["kept.bin".to_owned()],
        "discarding nothing must remove nothing"
    );
    ensure_bytes_eq(
        "the untouched neighbour",
        &read_file(provider, &kept)?,
        b"kept",
    )?;
    Ok(())
}

fn discarding_never_touches_a_published_destination(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/published.bin")?;
    let bytes = payload(512);

    let mut handle = expect_ok(
        "write(/published.bin) with a staging tag",
        provider.write(
            &dest,
            WriteOptions {
                staging_tag: Some(tag("case-published")?),
                ..WriteOptions::default()
            },
        ),
    )?;
    expect_ok("offering bytes", handle.write_all(&bytes))?;
    expect_ok("publishing", handle.finish())?;

    // The same tag the write used: a completed write is not an incomplete one,
    // and reusing the tag is the sharpest way to say so.
    expect_ok(
        "discard_incomplete after the write published",
        provider.discard_incomplete(&dest, &tag("case-published")?),
    )?;

    ensure_bytes_eq(
        "a published destination after discarding its tag",
        &read_file(provider, &dest)?,
        &bytes,
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["published.bin".to_owned()],
        "a published destination must survive a discard of the tag that made it"
    );
    Ok(())
}

fn discarding_one_tag_leaves_another_tags_write_publishable(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let doomed = vp("/doomed.bin")?;
    let survivor = vp("/survivor.bin")?;
    let bytes = payload(2048);

    let mut doomed_handle = expect_ok(
        "write(/doomed.bin)",
        provider.write(
            &doomed,
            WriteOptions {
                staging_tag: Some(tag("case-doomed")?),
                ..WriteOptions::default()
            },
        ),
    )?;
    let mut survivor_handle = expect_ok(
        "write(/survivor.bin)",
        provider.write(
            &survivor,
            WriteOptions {
                staging_tag: Some(tag("case-survivor")?),
                ..WriteOptions::default()
            },
        ),
    )?;
    expect_ok(
        "offering bytes to the doomed write",
        doomed_handle.write_all(&bytes),
    )?;
    expect_ok(
        "offering bytes to the surviving write",
        survivor_handle.write_all(&bytes),
    )?;

    // Both writes are in flight, side by side, in the same directory. This is
    // the shape recovery runs in: cleaning up after a dead job while a live
    // one is still working.
    expect_ok(
        "discarding one in-flight write",
        provider.discard_incomplete(&doomed, &tag("case-doomed")?),
    )?;
    drop(doomed_handle);

    expect_ok(
        "the untouched write must still publish",
        survivor_handle.finish(),
    )?;

    ensure_bytes_eq(
        "the surviving write's content",
        &read_file(provider, &survivor)?,
        &bytes,
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["survivor.bin".to_owned()],
        "only the write that was left alone may appear"
    );
    Ok(())
}

// ------------------------------------------------------- streaming handles ---

fn write_read_round_trip_is_byte_exact(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/round_trip.bin")?;
    let bytes = payload(64);
    write_file(provider, &path, &bytes)?;

    ensure_bytes_eq(
        "a file read back must equal the file written",
        &read_file(provider, &path)?,
        &bytes,
    )?;
    let meta = metadata(provider, &path)?;
    ensure_eq!(
        meta.size,
        bytes.len() as u64,
        "metadata must report the size actually written"
    );
    ensure!(
        !meta.is_dir(),
        "a written file must not report as a directory"
    );
    Ok(())
}

fn a_large_write_is_accepted_across_many_chunks(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/large.bin")?;
    // Larger than any plausible internal buffer, offered in small pieces: the
    // completed file must hold exactly the bytes offered, in order.
    let bytes = payload(100_000);

    let mut handle = expect_ok(
        "write(/large.bin)",
        provider.write(&path, WriteOptions::default()),
    )?;
    let mut offers = 0usize;
    for chunk in bytes.chunks(97) {
        expect_ok(
            "offering a chunk to the write handle",
            handle.write_all(chunk),
        )?;
        offers += 1;
    }
    expect_ok("finish(/large.bin)", handle.finish())?;
    ensure!(
        offers > 1,
        "harness bug: the large-write case offered the payload in one go"
    );

    // Drain the read side incrementally too — the contract is that a read
    // yields bytes as a stream, not that it can materialise a file.
    let mut reader = expect_ok("read(/large.bin)", provider.read(&path))?;
    let mut buf = [0u8; 1024];
    let mut got = Vec::with_capacity(bytes.len());
    let mut chunks = 0usize;
    loop {
        let read = expect_ok("read chunk", reader.read(&mut buf))?;
        if read == 0 {
            break;
        }
        got.extend_from_slice(&buf[..read]);
        chunks += 1;
    }
    ensure_bytes_eq("a 100 KB write read back", &got, &bytes)?;
    ensure!(
        chunks > 1,
        "a 100 KB file arrived in a single chunk: `read` must yield incrementally"
    );
    ensure_eq!(
        metadata(provider, &path)?.size,
        bytes.len() as u64,
        "metadata must report the whole payload"
    );
    Ok(())
}

// --------------------------------------------------------- atomic publish ---

fn an_in_flight_destination_is_invisible_to_every_operation(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/in_flight.txt")?;
    let marker = vp("/marker.txt")?;
    // A neighbour, so "the listing shows nothing new" cannot pass by the
    // listing being empty for unrelated reasons.
    write_file(provider, &marker, b"marker")?;

    let mut handle = expect_ok(
        "write(/in_flight.txt)",
        provider.write(&dest, WriteOptions::default()),
    )?;
    expect_ok("offering bytes", handle.write_all(&payload(2048)))?;

    // All three, deliberately: "hidden from list but visible to metadata"
    // does not satisfy the invariant.
    expect_err(
        "metadata of an in-flight destination",
        provider.metadata(&dest),
        "NotFound",
    )?;
    expect_err(
        "read of an in-flight destination",
        provider.read(&dest),
        "NotFound",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["marker.txt".to_owned()],
        "list must not reveal an in-flight write, nor any temporary staged for it"
    );

    drop(handle);
    Ok(())
}

fn an_abandoned_write_leaves_no_entry_and_no_enumerable_temporary(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/abandoned.txt")?;
    let kept = vp("/kept.txt")?;
    write_file(provider, &kept, b"kept")?;

    {
        let mut handle = expect_ok(
            "write(/abandoned.txt)",
            provider.write(&dest, WriteOptions::default()),
        )?;
        expect_ok("offering bytes", handle.write_all(&payload(4096)))?;
        // Dropped without finishing: the write is abandoned.
    }

    expect_err(
        "metadata of an abandoned destination",
        provider.metadata(&dest),
        "NotFound",
    )?;
    expect_err(
        "read of an abandoned destination",
        provider.read(&dest),
        "NotFound",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["kept.txt".to_owned()],
        "the listing must show exactly what was there before — a temporary the \
         provider staged into must not be enumerable either"
    );
    ensure_bytes_eq(
        "the untouched neighbour",
        &read_file(provider, &kept)?,
        b"kept",
    )?;
    Ok(())
}

fn an_abandoned_overwrite_leaves_the_original_content_intact(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/overwritten.bin")?;
    // Comfortably longer than the replacement, so a truncation shows up as a
    // size difference as well as a content one — and comfortably *shorter*
    // than any plausible internal buffer, so that a provider which drops bytes
    // past a cap fails the large-write case for that defect instead of failing
    // this one before it has done anything an abandoned overwrite could break.
    let original = payload(3000);
    write_file(provider, &path, &original)?;

    {
        let mut handle = expect_ok(
            "write over an existing file",
            provider.write(&path, WriteOptions::default()),
        )?;
        expect_ok("offering bytes", handle.write_all(b"REPLACEMENT"))?;
    }

    ensure_bytes_eq(
        "the original content after an abandoned overwrite",
        &read_file(provider, &path)?,
        &original,
    )?;
    ensure_eq!(
        metadata(provider, &path)?.size,
        original.len() as u64,
        "an abandoned overwrite must not truncate the original"
    );
    Ok(())
}

fn completing_a_write_publishes_the_whole_content(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/published.bin")?;
    let bytes = payload(5000);

    let mut handle = expect_ok(
        "write(/published.bin)",
        provider.write(&dest, WriteOptions::default()),
    )?;
    for chunk in bytes.chunks(512) {
        expect_ok("offering a chunk", handle.write_all(chunk))?;
    }
    expect_ok("finish(/published.bin)", handle.finish())?;

    ensure_bytes_eq(
        "the published content",
        &read_file(provider, &dest)?,
        &bytes,
    )?;
    ensure_eq!(
        metadata(provider, &dest)?.size,
        bytes.len() as u64,
        "publication must expose the whole payload, never an intermediate size"
    );
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["published.bin".to_owned()],
        "the destination must be observable at its final name once finished"
    );
    Ok(())
}

// ------------------------------------------------------ no-replace publish ---
//
// Every payload here stays at or below 256 bytes. Not an accident: the
// discrimination tests in `tests/conformance.rs` register wrappers that keep
// only the first 256 (or 4096) bytes of a write, and pin the exact set of
// cases each must fail. These cases are about *which* entry survives a
// collision, which a short, non-repeating payload already decides.

/// A second deterministic payload, distinct from [`payload`] at every offset
/// that matters, so "the occupant is unchanged" cannot pass by the writer's
/// bytes happening to equal the occupant's.
fn other_payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 17 + 101) % 241) as u8).collect()
}

fn no_replace() -> WriteOptions {
    WriteOptions {
        no_replace: true,
        ..WriteOptions::default()
    }
}

fn a_no_replace_write_reports_an_occupant_created_mid_write(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/claimed.bin")?;
    let kept = vp("/kept.txt")?;
    write_file(provider, &kept, b"kept")?;
    let mine = payload(200);
    let theirs = other_payload(180);

    let mut handle = expect_ok(
        "write(/claimed.bin) with no_replace",
        provider.write(&dest, no_replace()),
    )?;
    expect_ok("offering bytes", handle.write_all(&mine))?;

    // Another writer takes the name while this write is still in flight.
    write_file(provider, &dest, &theirs)?;

    expect_err(
        "finishing a no-replace write whose destination was taken mid-write",
        handle.finish(),
        "AlreadyExists",
    )?;
    ensure_bytes_eq(
        "the other writer's file after a refused no-replace publish",
        &read_file(provider, &dest)?,
        &theirs,
    )?;
    ensure_eq!(
        metadata(provider, &dest)?.size,
        theirs.len() as u64,
        "a refused no-replace publish must not change the occupant's size"
    );
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["claimed.bin".to_owned(), "kept.txt".to_owned()],
        "a refused no-replace publish must remove its staged artefact, leaving nothing enumerable"
    );
    Ok(())
}

fn a_no_replace_write_to_a_free_destination_publishes_normally(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/fresh.bin")?;
    let kept = vp("/kept.txt")?;
    write_file(provider, &kept, b"kept")?;
    let bytes = payload(240);

    let mut handle = expect_ok(
        "write(/fresh.bin) with no_replace",
        provider.write(&dest, no_replace()),
    )?;
    for chunk in bytes.chunks(64) {
        expect_ok("offering a chunk", handle.write_all(chunk))?;
    }
    expect_ok(
        "finishing a no-replace write to a free destination",
        handle.finish(),
    )?;

    ensure_bytes_eq(
        "the no-replace publication",
        &read_file(provider, &dest)?,
        &bytes,
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["fresh.bin".to_owned(), "kept.txt".to_owned()],
        "a no-replace publish to a free name must appear exactly once, with no staging name"
    );
    Ok(())
}

fn a_default_write_over_an_existing_file_replaces_it_atomically(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/replaced.bin")?;
    let original = payload(250);
    let replacement = other_payload(120);
    write_file(provider, &path, &original)?;

    let mut handle = expect_ok(
        "write over an existing file with default options",
        provider.write(&path, WriteOptions::default()),
    )?;
    expect_ok("offering bytes", handle.write_all(&replacement))?;

    // Never an intermediate state: until publication the original is whole.
    ensure_bytes_eq(
        "the original while its replacement is in flight",
        &read_file(provider, &path)?,
        &original,
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["replaced.bin".to_owned()],
        "an in-flight replacement must not add an enumerable entry"
    );

    expect_ok("finishing a default replacing write", handle.finish())?;

    ensure_bytes_eq(
        "the replaced content",
        &read_file(provider, &path)?,
        &replacement,
    )?;
    ensure_eq!(
        metadata(provider, &path)?.size,
        replacement.len() as u64,
        "the replacement must be published in full, without the original's tail"
    );
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["replaced.bin".to_owned()],
        "a replacing publish must leave exactly one entry"
    );
    Ok(())
}

fn a_no_replace_fast_copy_never_replaces_an_occupant(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let src = vp("/nr_src.bin")?;
    let occupied = vp("/nr_occupied.bin")?;
    let body = payload(200);
    let occupant = other_payload(150);
    write_file(provider, &src, &body)?;
    write_file(provider, &occupied, &occupant)?;
    let opts = || FastCopyOptions {
        no_replace: true,
        ..FastCopyOptions::default()
    };

    if !provider.capabilities().fast_copy {
        // The different outcome a provider without fast copy owes: the
        // request is refused as a fallback, and the occupant is untouched.
        let mut on_segment = |_p: FastCopyProgress| true;
        match provider.fast_copy(&src, &occupied, opts(), &mut on_segment) {
            Ok(report) => fail!(
                "fast_copy is not advertised, yet a no-replace fast_copy published {report:?}"
            ),
            Err(err) => ensure!(
                err.is_fast_copy_fallback(),
                "an unadvertised fast_copy must be refused as a fallback, got {err:?}"
            ),
        }
        ensure_bytes_eq(
            "the occupant after a refused fast_copy",
            &read_file(provider, &occupied)?,
            &occupant,
        )?;
        ensure_eq!(
            listing(provider, &root()?)?,
            vec!["nr_occupied.bin".to_owned(), "nr_src.bin".to_owned()],
            "a refused fast_copy must change nothing"
        );
        return Ok(());
    }

    // 1. Occupied before the copy starts.
    let mut on_segment = |_p: FastCopyProgress| true;
    expect_err(
        "no-replace fast_copy onto an occupied destination",
        provider.fast_copy(&src, &occupied, opts(), &mut on_segment),
        "AlreadyExists",
    )?;
    ensure_bytes_eq(
        "the occupant after a refused no-replace fast_copy",
        &read_file(provider, &occupied)?,
        &occupant,
    )?;

    // 2. Occupied while the copy is in progress: the check belongs to
    //    publication, not to the start of the copy.
    let raced = vp("/nr_raced.bin")?;
    let late = other_payload(90);
    let mut planted: Option<Result<(), String>> = None;
    let mut on_segment = |_p: FastCopyProgress| {
        if planted.is_none() {
            planted = Some(write_file(provider, &raced, &late));
        }
        true
    };
    let outcome = provider.fast_copy(&src, &raced, opts(), &mut on_segment);
    match planted {
        Some(planted) => {
            planted?;
            expect_err(
                "no-replace fast_copy whose destination was taken mid-copy",
                outcome,
                "AlreadyExists",
            )?;
            ensure_bytes_eq(
                "the file planted mid-copy",
                &read_file(provider, &raced)?,
                &late,
            )?;
        }
        // No progress callback before publication: the name was free when
        // the copy published, so it must simply have published.
        None => {
            expect_ok("no-replace fast_copy to a then-free name", outcome)?;
            ensure_bytes_eq(
                "the fast_copy publication",
                &read_file(provider, &raced)?,
                &body,
            )?;
        }
    }

    // 3. Free destination: publishes normally.
    let free = vp("/nr_free.bin")?;
    let mut on_segment = |_p: FastCopyProgress| true;
    expect_ok(
        "no-replace fast_copy to a free destination",
        provider.fast_copy(&src, &free, opts(), &mut on_segment),
    )?;
    ensure_bytes_eq(
        "the no-replace fast_copy publication",
        &read_file(provider, &free)?,
        &body,
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec![
            "nr_free.bin".to_owned(),
            "nr_occupied.bin".to_owned(),
            "nr_raced.bin".to_owned(),
            "nr_src.bin".to_owned(),
        ],
        "refused and successful no-replace fast copies must leave no staging name"
    );
    Ok(())
}

fn a_publish_over_a_path_that_became_a_directory_is_refused(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dest = vp("/contested")?;
    let mut handle = expect_ok(
        "write(/contested)",
        provider.write(&dest, WriteOptions::default()),
    )?;
    expect_ok("offering bytes", handle.write_all(&payload(256)))?;

    // The name is free until publication — that is the invariant — so this
    // must succeed while the write is still in flight.
    mkdir(provider, &dest)?;

    ensure!(
        handle.finish().is_err(),
        "publishing over a path that became a directory must fail rather than replace it"
    );
    ensure!(
        metadata(provider, &dest)?.is_dir(),
        "the directory must survive a publish that was refused"
    );
    ensure_eq!(
        listing(provider, &dest)?,
        Vec::<String>::new(),
        "the refused publish must not have left its content inside the directory"
    );
    Ok(())
}

// ----------------------------------------------------------- capabilities ---

/// The capability contract in **both** directions.
///
/// A suite that only skipped the false-flag cases would prove nothing: the
/// whole point of a flag is that a caller can tell "this provider cannot do
/// this" from "this attempt failed" without parsing an error message. So every
/// flag reported false has its operation invoked on an input an implementing
/// provider would accept, and must refuse it having changed nothing; every flag
/// reported true has its operation invoked on a valid input, and must succeed.
fn capability_flags_are_obligations(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let root = root()?;
    let caps = expect_ok(
        "querying capabilities for the conformance root",
        provider.capabilities_at(&root),
    )?;

    ensure!(
        !caps.atomic_publish || caps.write,
        "capabilities().atomic_publish is true while write is false: there is no write for it to qualify"
    );
    ensure!(
        !caps.fast_copy || (caps.write && caps.atomic_publish),
        "capabilities().fast_copy is true while write/atomic_publish is false: fast copy reuses the staged write contract"
    );

    // Build something the refused operations could damage, using only what
    // this provider claims to offer. Without it the "changed nothing" half
    // would be asserted against an empty medium, which nothing can disturb.
    //
    // The nested file is what makes the fingerprint's *recursion* load-bearing:
    // damage one directory down is invisible to a fingerprint that only walks
    // the root, and `tests/conformance.rs` registers providers that do exactly
    // that damage. Its content is a payload rather than a literal so that a
    // same-length corruption of it has somewhere to show up.
    let fixture_dir = vp("/caps_fixture_dir")?;
    let fixture_file = vp("/caps_fixture.txt")?;
    let nested_file = vp("/caps_fixture_dir/nested.bin")?;
    if caps.mkdir {
        mkdir(provider, &fixture_dir)?;
    }
    if caps.write {
        write_file(provider, &fixture_file, b"capability fixture")?;
        if caps.mkdir {
            write_file(provider, &nested_file, &payload(96))?;
        }
    }

    let before = super::fingerprint(provider);

    // --- flags reported false: refused, having changed nothing -----------
    for capability in Capability::ALL {
        if capability.is_set(&caps) {
            continue;
        }
        let outcome: VfsResult<()> = match capability {
            Capability::List => provider.list(&root, ListOptions::default()).map(|_| ()),
            Capability::Metadata => provider.metadata(&root).map(|_| ()),
            Capability::MetadataNoFollow => provider.metadata_no_follow(&root).map(|_| ()),
            Capability::Read => provider.read(&fixture_file).map(|_| ()),
            Capability::ReadBoundedNoFollow => provider
                .read_bounded_no_follow(&fixture_file, 0)
                .map(|_| ()),
            Capability::Write => provider
                .write(&vp("/caps_refused.txt")?, WriteOptions::default())
                .map(|_| ()),
            Capability::Mkdir => provider.mkdir(&vp("/caps_refused_dir")?),
            Capability::Delete => provider.delete(&fixture_file, DeleteMode::Single),
            Capability::Rename => provider.rename(
                &fixture_file,
                &vp("/caps_refused_dst.txt")?,
                RenameOptions::default(),
            ),
            Capability::Watch => provider.watch(&root).map(|_| ()),
            // Not an operation of its own — it qualifies HOW `write`
            // publishes. Its false half is the atomic-publish cases reporting
            // a skip, which the caller's expected-skip list has to name.
            Capability::AtomicPublish => continue,
            Capability::FastCopy => {
                let mut on_segment = |_p: FastCopyProgress| true;
                provider
                    .fast_copy(
                        &fixture_file,
                        &vp("/caps_refused_fast.bin")?,
                        FastCopyOptions::default(),
                        &mut on_segment,
                    )
                    .map(|_| ())
            }
            Capability::StrongMutationProof => {
                provider.capture_mutation_proof(&fixture_file).map(|_| ())
            }
            Capability::UndoBackup => provider
                .stash_undo_backup(&fixture_file, &undo_tag("caps-refused-backup")?)
                .map(|_| ()),
            Capability::SetMtime => provider.set_attributes(
                &fixture_file,
                &SetAttributesRequest {
                    mtime: Some(1_700_000_000),
                    ..Default::default()
                },
            ),
            Capability::SetWindowsAttrs => provider.set_attributes(
                &fixture_file,
                &SetAttributesRequest {
                    archive: Some(true),
                    ..Default::default()
                },
            ),
            Capability::SetPosixMode => provider.set_attributes(
                &fixture_file,
                &SetAttributesRequest {
                    posix_mode: Some(0o644),
                    ..Default::default()
                },
            ),
        };
        match outcome {
            Err(VfsError::Unsupported { op }) => {
                let expected_op = match capability {
                    Capability::StrongMutationProof => "capture_mutation_proof",
                    Capability::UndoBackup => "stash_undo_backup",
                    Capability::SetMtime
                    | Capability::SetWindowsAttrs
                    | Capability::SetPosixMode => "set_attributes",
                    _ => capability.flag(),
                };
                ensure_eq!(
                    op,
                    expected_op,
                    "a refusal must name the operation it refused"
                )
            }
            other => fail!(
                "capabilities().{flag} is false, so {flag}() must return Unsupported having \
                 changed nothing; got {other:?}",
                flag = capability.flag()
            ),
        }
        let after = super::fingerprint(provider);
        ensure_eq!(
            after.as_str(),
            before.as_str(),
            "the refused {}() changed the medium",
            capability.flag()
        );
    }

    // --- flags reported true: they work on a valid input -----------------

    // Both reads, `rename` and `delete` need an entry to work on, and the only
    // way to obtain one is the provider's own write side: a registered factory
    // hands back an **empty** medium by contract. A provider reporting any of
    // them true while reporting `write` false therefore leaves this half with
    // nothing to assert, and says which flag it was rather than vanishing.
    if !caps.write {
        if let Some(stranded) = [
            Capability::Read,
            Capability::ReadBoundedNoFollow,
            Capability::Rename,
            Capability::Delete,
            Capability::SetMtime,
            Capability::SetWindowsAttrs,
            Capability::SetPosixMode,
        ]
        .into_iter()
        .find(|capability| capability.is_set(&caps))
        {
            skip!(
                "provider reports capabilities().{} = true but offers no way to obtain an entry \
                 to exercise it: write is unsupported and a provider under test starts over an \
                 empty medium",
                stranded.flag()
            );
        }
    }

    if caps.mkdir {
        expect_ok("mkdir on a free path", provider.mkdir(&vp("/caps_ok_dir")?))?;
    }
    // The skip above is what makes this unconditional: whenever any of the
    // file operations below runs, `write` created this file.
    let mut movable = vp("/caps_ok.txt")?;
    let supported = b"supported";
    if caps.write {
        write_file(provider, &movable, supported)?;
    }
    if caps.read {
        expect_ok("read of an existing file", provider.read(&movable))?;
    }
    if caps.metadata {
        expect_ok("metadata of the root", provider.metadata(&root))?;
    }
    if caps.metadata_no_follow {
        let path = if caps.write { &movable } else { &root };
        let sampled = expect_ok(
            "metadata_no_follow of an existing node",
            provider.metadata_no_follow(path),
        )?;
        if caps.write {
            ensure_eq!(
                sampled.file_type,
                quickthorn_vfs::FileType::File,
                "strict metadata must identify the written regular file"
            );
            ensure_eq!(
                sampled.size,
                supported.len() as u64,
                "strict metadata must report the written file's size"
            );
        }
    }
    if caps.read_bounded_no_follow {
        let bytes = expect_ok(
            "read_bounded_no_follow of an existing regular file",
            provider.read_bounded_no_follow(&movable, supported.len()),
        )?;
        ensure_eq!(
            bytes.as_slice(),
            supported.as_slice(),
            "bounded read must return the written regular file's bytes"
        );
    }
    if caps.list {
        expect_ok(
            "list of the root",
            provider.list(&root, ListOptions::default()),
        )?;
    }
    if caps.rename {
        let to = vp("/caps_ok_renamed.txt")?;
        expect_ok(
            "rename onto a free destination",
            provider.rename(&movable, &to, RenameOptions::default()),
        )?;
        movable = to;
    }
    if caps.fast_copy {
        // Before delete: need a live source. Destination must be free.
        let dest = vp("/caps_ok_fast.bin")?;
        let mut on_segment = |_p: FastCopyProgress| true;
        expect_ok(
            "fast_copy onto a free destination",
            provider.fast_copy(&movable, &dest, FastCopyOptions::default(), &mut on_segment),
        )?;
    }
    if caps.strong_mutation_proof {
        let proof = expect_ok(
            "capture_mutation_proof of an existing file",
            provider.capture_mutation_proof(&movable),
        )?;
        ensure!(
            expect_ok(
                "mutation_proof_matches for unchanged state",
                provider.mutation_proof_matches(&movable, &proof),
            )?,
            "a newly captured proof must match unchanged state"
        );
    }
    if caps.undo_backup {
        let backup_path = vp("/caps_ok_backup.txt")?;
        let backup_tag = undo_tag("caps-ok-backup")?;
        write_file(provider, &backup_path, b"backup capability")?;
        expect_ok(
            "stash_undo_backup on an existing destination",
            provider.stash_undo_backup(&backup_path, &backup_tag),
        )?;
        expect_ok(
            "restore_undo_backup into the vacant destination",
            provider.restore_undo_backup(&backup_path, &backup_tag),
        )?;
    }
    if caps.set_mtime {
        let target_mtime = 1_700_000_000;
        expect_ok(
            "set_attributes(mtime) on an existing file",
            provider.set_attributes(
                &movable,
                &SetAttributesRequest {
                    mtime: Some(target_mtime),
                    ..Default::default()
                },
            ),
        )?;
        ensure_eq!(
            metadata(provider, &movable)?.mtime,
            Some(target_mtime),
            "metadata must report the mtime set by set_attributes"
        );
    }
    if caps.set_windows_attrs {
        expect_ok(
            "set_attributes(archive) on an existing file",
            provider.set_attributes(
                &movable,
                &SetAttributesRequest {
                    archive: Some(true),
                    ..Default::default()
                },
            ),
        )?;
    }
    if caps.set_posix_mode {
        expect_ok(
            "set_attributes(posix_mode) on an existing file",
            provider.set_attributes(
                &movable,
                &SetAttributesRequest {
                    posix_mode: Some(0o644),
                    ..Default::default()
                },
            ),
        )?;
    }
    if caps.delete {
        expect_ok(
            "delete of an existing file",
            provider.delete(&movable, DeleteMode::Single),
        )?;
    }
    if caps.watch {
        expect_ok("watch of the root", provider.watch(&root))?;
    }
    Ok(())
}

// ------------------------------------------------------------------ mkdir ---

fn mkdir_creates_one_empty_directory(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dir = vp("/docs")?;
    mkdir(provider, &dir)?;

    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["docs".to_owned()],
        "the new directory must appear in its parent's listing"
    );
    ensure!(
        metadata(provider, &dir)?.is_dir(),
        "mkdir must create a directory, not something else"
    );
    ensure_eq!(
        listing(provider, &dir)?,
        Vec::<String>::new(),
        "a freshly created directory must be empty"
    );
    Ok(())
}

fn mkdir_onto_an_existing_directory_is_refused(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dir = vp("/docs")?;
    let inside = vp("/docs/keep.txt")?;
    mkdir(provider, &dir)?;
    write_file(provider, &inside, b"keep")?;

    expect_err(
        "mkdir onto an existing directory",
        provider.mkdir(&dir),
        "AlreadyExists",
    )?;
    // The refusal must not have emptied what was there.
    ensure_eq!(
        listing(provider, &dir)?,
        vec!["keep.txt".to_owned()],
        "a refused mkdir must leave the existing directory's contents alone"
    );
    ensure_bytes_eq("the file inside", &read_file(provider, &inside)?, b"keep")?;
    Ok(())
}

fn mkdir_onto_an_existing_file_is_refused_and_leaves_it_intact(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/notes.txt")?;
    write_file(provider, &path, b"original")?;

    // The dangerous half of the same rule: returning Ok here hands the caller
    // a directory it does not have.
    expect_err(
        "mkdir onto an existing file",
        provider.mkdir(&path),
        "AlreadyExists",
    )?;
    ensure_bytes_eq(
        "the file mkdir refused to replace",
        &read_file(provider, &path)?,
        b"original",
    )?;
    ensure!(
        !metadata(provider, &path)?.is_dir(),
        "a refused mkdir must not have turned the file into a directory"
    );
    Ok(())
}

fn mkdir_is_not_recursive(provider: &dyn VfsProvider, _expect: &Expectations) -> CaseResult {
    write_file(provider, &vp("/marker.txt")?, b"marker")?;

    expect_err(
        "mkdir with a missing parent",
        provider.mkdir(&vp("/a/b")?),
        "NotFound",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["marker.txt".to_owned()],
        "a refused mkdir must not have created the missing parent either"
    );
    Ok(())
}

fn mkdir_under_a_file_is_not_a_directory(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    write_file(provider, &vp("/blocker.txt")?, b"blocker")?;

    expect_err(
        "mkdir below a file",
        provider.mkdir(&vp("/blocker.txt/sub")?),
        "NotADirectory",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["blocker.txt".to_owned()],
        "a refused mkdir must not have disturbed the blocking file"
    );
    Ok(())
}

// ----------------------------------------------------------------- delete ---

fn single_delete_removes_a_file(provider: &dyn VfsProvider, _expect: &Expectations) -> CaseResult {
    let doomed = vp("/doomed.txt")?;
    let kept = vp("/kept.txt")?;
    write_file(provider, &doomed, b"doomed")?;
    write_file(provider, &kept, b"kept")?;

    expect_ok(
        "single delete of a file",
        provider.delete(&doomed, DeleteMode::Single),
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["kept.txt".to_owned()],
        "delete must remove exactly the named entry"
    );
    expect_err(
        "metadata of a deleted file",
        provider.metadata(&doomed),
        "NotFound",
    )?;
    ensure_bytes_eq("the neighbour", &read_file(provider, &kept)?, b"kept")?;
    Ok(())
}

fn single_delete_removes_an_empty_directory(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    mkdir(provider, &vp("/empty")?)?;
    mkdir(provider, &vp("/kept")?)?;

    expect_ok(
        "single delete of an empty directory",
        provider.delete(&vp("/empty")?, DeleteMode::Single),
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["kept".to_owned()],
        "an empty directory is removable without the recursive mode"
    );
    Ok(())
}

/// The headline failure mode: a non-recursive delete must REFUSE a populated
/// directory, and must remove nothing on the way out.
fn single_delete_refuses_a_populated_directory(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let docs = vp("/docs")?;
    let leaf = vp("/docs/a.txt")?;
    let sub = vp("/docs/sub")?;
    let deep = vp("/docs/sub/b.txt")?;
    mkdir(provider, &docs)?;
    write_file(provider, &leaf, b"a")?;
    mkdir(provider, &sub)?;
    write_file(provider, &deep, b"b")?;

    expect_err(
        "single delete of a populated directory",
        provider.delete(&docs, DeleteMode::Single),
        "DirectoryNotEmpty",
    )?;

    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["docs".to_owned()],
        "the refused delete must have left the directory in place"
    );
    ensure_eq!(
        listing(provider, &docs)?,
        vec!["a.txt".to_owned(), "sub".to_owned()],
        "the refused delete must have left the directory's contents in place"
    );
    ensure_eq!(
        listing(provider, &sub)?,
        vec!["b.txt".to_owned()],
        "the refused delete must not have reached into the subtree either"
    );
    ensure_bytes_eq("the shallow entry", &read_file(provider, &leaf)?, b"a")?;
    ensure_bytes_eq("the deep entry", &read_file(provider, &deep)?, b"b")?;
    Ok(())
}

fn recursive_delete_removes_the_whole_tree(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let docs = vp("/docs")?;
    mkdir(provider, &docs)?;
    write_file(provider, &vp("/docs/a.txt")?, b"a")?;
    mkdir(provider, &vp("/docs/sub")?)?;
    write_file(provider, &vp("/docs/sub/b.txt")?, b"b")?;
    write_file(provider, &vp("/keep.txt")?, b"keep")?;

    expect_ok(
        "recursive delete of a populated directory",
        provider.delete(&docs, DeleteMode::Recursive),
    )?;

    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["keep.txt".to_owned()],
        "a recursive delete must remove the tree and nothing beside it"
    );
    for gone in ["/docs", "/docs/a.txt", "/docs/sub", "/docs/sub/b.txt"] {
        expect_err(
            &format!("metadata of {gone} after a recursive delete"),
            provider.metadata(&vp(gone)?),
            "NotFound",
        )?;
    }
    ensure_bytes_eq(
        "the untouched sibling",
        &read_file(provider, &vp("/keep.txt")?)?,
        b"keep",
    )?;
    Ok(())
}

fn deleting_a_missing_path_is_not_found_in_both_modes(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    write_file(provider, &vp("/marker.txt")?, b"marker")?;

    for mode in [DeleteMode::Single, DeleteMode::Recursive] {
        expect_err(
            &format!("delete of a missing path in {mode:?} mode"),
            provider.delete(&vp("/ghost")?, mode),
            "NotFound",
        )?;
    }
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["marker.txt".to_owned()],
        "a refused delete must not have removed anything else"
    );
    Ok(())
}

fn deleting_the_provider_root_is_refused(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    write_file(provider, &vp("/marker.txt")?, b"marker")?;

    for mode in [DeleteMode::Single, DeleteMode::Recursive] {
        expect_err(
            &format!("delete of the provider root in {mode:?} mode"),
            provider.delete(&root()?, mode),
            "InvalidInput",
        )?;
    }
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["marker.txt".to_owned()],
        "a refused root delete must have removed nothing"
    );
    Ok(())
}

// ----------------------------------------------------------------- rename ---

fn rename_moves_a_file_with_its_content(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let from = vp("/a.txt")?;
    let dst_dir = vp("/dst")?;
    let to = vp("/dst/b.txt")?;
    let bytes = payload(1024);
    mkdir(provider, &dst_dir)?;
    write_file(provider, &from, &bytes)?;

    expect_ok(
        "rename onto a free destination",
        provider.rename(&from, &to, RenameOptions::default()),
    )?;

    expect_err(
        "metadata of the source after a rename",
        provider.metadata(&from),
        "NotFound",
    )?;
    ensure_bytes_eq("the moved content", &read_file(provider, &to)?, &bytes)?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["dst".to_owned()],
        "the source name must be gone from its parent"
    );
    ensure_eq!(
        listing(provider, &dst_dir)?,
        vec!["b.txt".to_owned()],
        "the destination must hold exactly the moved entry"
    );
    Ok(())
}

fn rename_moves_a_directory_with_everything_beneath_it(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    mkdir(provider, &vp("/src")?)?;
    mkdir(provider, &vp("/src/deep")?)?;
    write_file(provider, &vp("/src/deep/leaf.txt")?, b"leaf")?;
    // A sibling whose name merely starts with the source's: a string-prefix
    // implementation drags it along, a segment-wise one does not.
    mkdir(provider, &vp("/srcx")?)?;
    write_file(provider, &vp("/srcx/other.txt")?, b"other")?;

    expect_ok(
        "rename of a directory",
        provider.rename(&vp("/src")?, &vp("/moved")?, RenameOptions::default()),
    )?;

    expect_err(
        "metadata of the moved directory's old name",
        provider.metadata(&vp("/src")?),
        "NotFound",
    )?;
    ensure_bytes_eq(
        "the deep entry after the move",
        &read_file(provider, &vp("/moved/deep/leaf.txt")?)?,
        b"leaf",
    )?;
    ensure_eq!(
        listing(provider, &vp("/moved")?)?,
        vec!["deep".to_owned()],
        "the directory must arrive with its children"
    );
    ensure_bytes_eq(
        "the prefix-sharing sibling",
        &read_file(provider, &vp("/srcx/other.txt")?)?,
        b"other",
    )?;
    Ok(())
}

/// The one write-side semantic the platforms genuinely split on, asserted
/// against what the provider **declared** rather than against whichever
/// platform default it inherited.
fn rename_over_an_existing_destination_matches_the_declaration(
    provider: &dyn VfsProvider,
    expect: &Expectations,
) -> CaseResult {
    let from = vp("/from.txt")?;
    let to = vp("/to.txt")?;
    write_file(provider, &from, b"source")?;
    write_file(provider, &to, b"destination")?;

    match expect.rename_over_existing {
        RenameOverExisting::Refuse => {
            expect_err(
                "rename over an existing destination",
                provider.rename(&from, &to, RenameOptions::default()),
                "AlreadyExists",
            )?;
            ensure_bytes_eq("the source", &read_file(provider, &from)?, b"source")?;
            ensure_bytes_eq(
                "the destination",
                &read_file(provider, &to)?,
                b"destination",
            )?;
            ensure_eq!(
                listing(provider, &root()?)?,
                vec!["from.txt".to_owned(), "to.txt".to_owned()],
                "a refused rename must leave both entries where they were"
            );
        }
        RenameOverExisting::ReplaceSilently => {
            expect_ok(
                "rename over an existing destination",
                provider.rename(&from, &to, RenameOptions::default()),
            )?;
            ensure_bytes_eq(
                "the replaced destination",
                &read_file(provider, &to)?,
                b"source",
            )?;
            expect_err(
                "metadata of the source after a replacing rename",
                provider.metadata(&from),
                "NotFound",
            )?;
            ensure_eq!(
                listing(provider, &root()?)?,
                vec!["to.txt".to_owned()],
                "a replacing rename must leave only the destination"
            );
        }
    }
    Ok(())
}

/// The declaration itself is part of the contract: `rename` over an existing
/// destination is **settled** as a refusal for every Quickthorn provider, so a
/// provider cannot declare its way onto the platform default and call the
/// result conformance.
fn rename_over_existing_declaration_matches_the_settled_contract(
    _provider: &dyn VfsProvider,
    expect: &Expectations,
) -> CaseResult {
    ensure!(
        matches!(expect.rename_over_existing, RenameOverExisting::Refuse),
        "the write-side contract settles rename-over-existing as a refusal for every provider \
         (see VfsProvider::rename); this one declared {:?}, which is a statement of \
         non-conformance rather than a platform difference",
        expect.rename_over_existing
    );
    Ok(())
}

fn rename_with_overwrite_replaces_a_file_but_never_a_directory(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let from = vp("/from.txt")?;
    let to = vp("/to.txt")?;
    write_file(provider, &from, b"source")?;
    write_file(provider, &to, b"destination")?;

    expect_ok(
        "rename with overwrite onto an existing file",
        provider.rename(&from, &to, RenameOptions { overwrite: true }),
    )?;
    ensure_bytes_eq(
        "the replaced destination",
        &read_file(provider, &to)?,
        b"source",
    )?;
    expect_err(
        "metadata of the source after an overwriting rename",
        provider.metadata(&from),
        "NotFound",
    )?;

    // `overwrite` buys replacing a file, never discarding a directory tree.
    let dir_dst = vp("/dir_dst")?;
    let other = vp("/other.txt")?;
    mkdir(provider, &dir_dst)?;
    write_file(provider, &vp("/dir_dst/kept.txt")?, b"kept")?;
    write_file(provider, &other, b"other")?;

    expect_err(
        "rename with overwrite onto a directory",
        provider.rename(&other, &dir_dst, RenameOptions { overwrite: true }),
        "AlreadyExists",
    )?;
    ensure_bytes_eq(
        "the directory's content",
        &read_file(provider, &vp("/dir_dst/kept.txt")?)?,
        b"kept",
    )?;
    ensure_bytes_eq("the source", &read_file(provider, &other)?, b"other")?;
    Ok(())
}

fn renaming_a_path_onto_itself_is_a_no_op(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/a.txt")?;
    let bytes = payload(512);
    write_file(provider, &path, &bytes)?;

    expect_ok(
        "rename of a path onto itself",
        provider.rename(&path, &path, RenameOptions::default()),
    )?;
    ensure_bytes_eq(
        "the untouched content",
        &read_file(provider, &path)?,
        &bytes,
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["a.txt".to_owned()],
        "a self-rename must change nothing"
    );
    Ok(())
}

fn renaming_a_directory_into_its_own_descendant_is_refused(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    mkdir(provider, &vp("/src")?)?;
    mkdir(provider, &vp("/src/sub")?)?;
    write_file(provider, &vp("/src/sub/leaf.txt")?, b"leaf")?;

    expect_err(
        "rename of a directory into its own descendant",
        provider.rename(
            &vp("/src")?,
            &vp("/src/sub/inner")?,
            RenameOptions::default(),
        ),
        "InvalidInput",
    )?;
    ensure_bytes_eq(
        "the tree the naive implementation loses",
        &read_file(provider, &vp("/src/sub/leaf.txt")?)?,
        b"leaf",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["src".to_owned()],
        "the refused move must have left the tree where it was"
    );
    Ok(())
}

fn renaming_a_missing_source_is_not_found(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    write_file(provider, &vp("/marker.txt")?, b"marker")?;

    expect_err(
        "rename of a missing source",
        provider.rename(&vp("/ghost")?, &vp("/x.txt")?, RenameOptions::default()),
        "NotFound",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["marker.txt".to_owned()],
        "a refused rename must not have created the destination"
    );
    Ok(())
}

fn renaming_the_provider_root_is_refused(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    write_file(provider, &vp("/marker.txt")?, b"marker")?;

    expect_err(
        "rename of the provider root",
        provider.rename(&root()?, &vp("/elsewhere")?, RenameOptions::default()),
        "InvalidInput",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["marker.txt".to_owned()],
        "a refused root rename must have moved nothing"
    );
    Ok(())
}

// ------------------------------------------------------------------ write ---

fn writing_over_an_existing_file_replaces_content_and_size(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let path = vp("/a.txt")?;
    write_file(provider, &path, &payload(4000))?;
    write_file(provider, &path, b"short")?;

    ensure_bytes_eq(
        "the replacing content",
        &read_file(provider, &path)?,
        b"short",
    )?;
    ensure_eq!(
        metadata(provider, &path)?.size,
        5,
        "a replacing write must shrink the file, not leave the old tail behind"
    );
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["a.txt".to_owned()],
        "a replacing write must not leave a second entry"
    );
    Ok(())
}

fn writing_a_directory_is_refused(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dir = vp("/docs")?;
    mkdir(provider, &dir)?;
    write_file(provider, &vp("/docs/inner.txt")?, b"inner")?;

    expect_err(
        "write targeting a directory",
        provider.write(&dir, WriteOptions::default()),
        "IsADirectory",
    )?;
    ensure_eq!(
        listing(provider, &dir)?,
        vec!["inner.txt".to_owned()],
        "a refused write must not have disturbed the directory"
    );
    ensure_bytes_eq(
        "the directory's content",
        &read_file(provider, &vp("/docs/inner.txt")?)?,
        b"inner",
    )?;
    Ok(())
}

fn writing_into_a_missing_parent_is_not_found(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    write_file(provider, &vp("/marker.txt")?, b"marker")?;

    expect_err(
        "write into a missing directory",
        provider.write(&vp("/nope/a.txt")?, WriteOptions::default()),
        "NotFound",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["marker.txt".to_owned()],
        "`write` never creates the parent directory — that is the caller's decision"
    );
    Ok(())
}

fn reading_a_missing_path_or_a_directory_is_refused(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let dir = vp("/docs")?;
    mkdir(provider, &dir)?;

    expect_err(
        "read of a missing path",
        provider.read(&vp("/ghost")?),
        "NotFound",
    )?;
    expect_err("read of a directory", provider.read(&dir), "IsADirectory")?;
    expect_err("read of the root", provider.read(&root()?), "IsADirectory")?;
    Ok(())
}

// ------------------------------------------- declared platform differences ---

/// Names differing only in case, asserted against the declared sensitivity.
///
/// Two providers disagreeing here is exactly the defect this suite exists for:
/// a copy engine that passes every in-memory test overwrites a user's
/// `Report.txt` with their `report.txt` the first time it meets a Mac.
fn names_differing_only_in_case_match_the_declaration(
    provider: &dyn VfsProvider,
    expect: &Expectations,
) -> CaseResult {
    let upper = vp("/File.txt")?;
    let lower = vp("/file.txt")?;
    let first = b"written through the upper-case spelling";
    let second = b"written through the lower-case spelling";

    write_file(provider, &upper, first)?;
    write_file(provider, &lower, second)?;

    match expect.case_sensitivity {
        CaseSensitivity::Sensitive => {
            ensure_eq!(
                listing(provider, &root()?)?,
                vec!["File.txt".to_owned(), "file.txt".to_owned()],
                "a case-sensitive provider must keep both spellings as distinct entries"
            );
            ensure_bytes_eq("the upper-case entry", &read_file(provider, &upper)?, first)?;
            ensure_bytes_eq(
                "the lower-case entry",
                &read_file(provider, &lower)?,
                second,
            )?;
        }
        CaseSensitivity::Insensitive => {
            let names = listing(provider, &root()?)?;
            ensure_eq!(
                names.len(),
                1,
                "a case-insensitive provider must fold both spellings onto one entry"
            );
            ensure!(
                names[0].eq_ignore_ascii_case("file.txt"),
                "the surviving entry must be the one both spellings addressed, got {:?}",
                names[0]
            );
            // Both spellings must reach it, and it must hold what the SECOND
            // write left — the first was replaced, not kept beside it.
            ensure_bytes_eq(
                "the entry reached through the upper-case spelling",
                &read_file(provider, &upper)?,
                second,
            )?;
            ensure_bytes_eq(
                "the entry reached through the lower-case spelling",
                &read_file(provider, &lower)?,
                second,
            )?;
        }
    }
    Ok(())
}

/// Names a platform reserves, probed in **both** directions: one the provider
/// declared must be refused, one it did not declare must be ordinary.
fn reserved_names_are_refused_and_others_are_creatable(
    provider: &dyn VfsProvider,
    expect: &Expectations,
) -> CaseResult {
    // Lower-case on purpose: Windows treats device names case-insensitively,
    // and a lower-case probe survives a provider that folds names.
    const PROBES: &[&str] = &["con", "prn", "nul", "aux"];

    let mut creatable: Vec<String> = Vec::new();
    for probe in PROBES {
        let path = vp(&format!("/{probe}"))?;
        let declared = expect
            .reserved_names
            .iter()
            .any(|name| name.as_os_str() == OsStr::new(probe));

        if declared {
            let outcome = provider
                .write(&path, WriteOptions::default())
                .and_then(|mut handle| {
                    handle.write_all(probe.as_bytes())?;
                    handle.finish()
                });
            ensure!(
                outcome.is_err(),
                "{probe:?} is declared reserved, so creating it must be refused with a typed \
                 error; got {outcome:?}"
            );
        } else {
            write_file(provider, &path, probe.as_bytes())?;
            ensure_bytes_eq(
                &format!("the un-reserved name {probe:?}"),
                &read_file(provider, &path)?,
                probe.as_bytes(),
            )?;
            creatable.push((*probe).to_owned());
        }
    }

    creatable.sort();
    ensure_eq!(
        listing(provider, &root()?)?,
        creatable,
        "the listing must hold exactly the probe names this provider did not declare reserved"
    );
    Ok(())
}

/// A path well past the legacy Windows limit, or the declared limit's edge.
fn a_long_path_behaves_as_declared(
    provider: &dyn VfsProvider,
    expect: &Expectations,
) -> CaseResult {
    match expect.max_path_len {
        None => {
            // Five 60-character components: 305 display characters, past the
            // legacy 260-char Windows limit, with every component comfortably
            // inside a POSIX NAME_MAX of 255.
            let mut dir = String::new();
            for depth in 0..4 {
                dir.push('/');
                dir.push_str(&format!("{}{depth}", "d".repeat(59)));
                mkdir(provider, &vp(&dir)?)?;
            }
            let leaf = format!("{}f", "l".repeat(59));
            let file = format!("{dir}/{leaf}");
            ensure!(
                file.len() > 260,
                "harness bug: the long-path case built only {} characters",
                file.len()
            );

            let bytes = payload(512);
            let path = vp(&file)?;
            write_file(provider, &path, &bytes)?;
            ensure_bytes_eq(
                "the content at a long path",
                &read_file(provider, &path)?,
                &bytes,
            )?;
            ensure_eq!(
                listing(provider, &vp(&dir)?)?,
                vec![leaf],
                "a long path must be enumerable at its final component too"
            );
        }
        Some(limit) => {
            // A failure, not a skip: a limit this small describes a medium
            // that cannot hold `/aaaaaaaaaaaaaaa`, so it is a mis-declaration
            // rather than a platform Quickthorn has to accommodate. Saying so out
            // loud beats reporting a skip nobody reads — and it keeps the
            // arithmetic below total.
            ensure!(
                limit >= 16,
                "a declared max_path_len of {limit} is too small to build a distinguishable \
                 under/over pair; declare None if the provider has no limit worth modelling"
            );
            // Exactly at the limit: "/" plus limit-1 characters.
            let at_limit = "a".repeat(limit - 1);
            let path = vp(&format!("/{at_limit}"))?;
            let bytes = payload(256);
            write_file(provider, &path, &bytes)?;
            ensure_bytes_eq(
                "the content at the declared limit",
                &read_file(provider, &path)?,
                &bytes,
            )?;

            let too_long = "b".repeat(limit + 20);
            let outcome = provider
                .write(&vp(&format!("/{too_long}"))?, WriteOptions::default())
                .map(|_| ());
            ensure!(
                outcome.is_err(),
                "a path of {} characters exceeds the declared limit of {limit} and must be \
                 refused; got {outcome:?}",
                too_long.len() + 1
            );
            ensure_eq!(
                listing(provider, &root()?)?,
                vec![at_limit],
                "the refused over-length write must not have created anything"
            );
        }
    }
    Ok(())
}

// -------------------------------------------------------------- fast copy ---

fn fast_copy_round_trip_is_byte_exact(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let src = vp("/fast_src.bin")?;
    let dest = vp("/fast_dst.bin")?;
    let body = payload(8192);
    write_file(provider, &src, &body)?;

    let mut on_segment = |_p: FastCopyProgress| true;
    expect_ok(
        "fast_copy(/fast_src.bin → /fast_dst.bin)",
        provider.fast_copy(&src, &dest, FastCopyOptions::default(), &mut on_segment),
    )?;

    ensure_bytes_eq(
        "fast_copy destination bytes",
        &read_file(provider, &dest)?,
        &body,
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["fast_dst.bin".to_owned(), "fast_src.bin".to_owned()],
        "both source and published destination must be enumerable; no staging name"
    );
    Ok(())
}

fn cancelled_fast_copy_leaves_no_destination_or_enumerable_temporary(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let src = vp("/fast_cancel_src.bin")?;
    let dest = vp("/fast_cancel_dst.bin")?;
    let kept = vp("/kept.txt")?;
    write_file(provider, &kept, b"kept")?;
    write_file(provider, &src, &payload(256 * 1024))?;

    let mut on_segment = |_p: FastCopyProgress| false;
    let err = match provider.fast_copy(&src, &dest, FastCopyOptions::default(), &mut on_segment) {
        Ok(report) => {
            return Err(Verdict::Fail(format!(
                "fast_copy must stop when on_segment returns false; published {report:?}"
            )));
        }
        Err(err) => err,
    };
    ensure!(
        !err.is_fast_copy_fallback(),
        "cancel must not be reported as a fast-copy fallback (got {err:?})"
    );
    expect_err(
        "metadata of a cancelled fast_copy destination",
        provider.metadata(&dest),
        "NotFound",
    )?;
    ensure_eq!(
        listing(provider, &root()?)?,
        vec!["fast_cancel_src.bin".to_owned(), "kept.txt".to_owned(),],
        "cancelled fast_copy must leave neither the destination nor an enumerable staging name"
    );
    ensure_bytes_eq("untouched neighbour", &read_file(provider, &kept)?, b"kept")?;
    Ok(())
}

// --------------------------------------------------------- set_attributes ---

fn set_attributes_updates_mtime_and_preserves_contents(
    provider: &dyn VfsProvider,
    _expect: &Expectations,
) -> CaseResult {
    let target = vp("/attrs_target.bin")?;
    let neighbour = vp("/attrs_neighbour.bin")?;
    let missing = vp("/attrs_missing.bin")?;
    let body = payload(128);
    write_file(provider, &target, &body)?;
    write_file(provider, &neighbour, b"neighbour")?;

    let target_mtime = 1_700_000_123;
    expect_ok(
        "set_attributes(mtime) on an existing file",
        provider.set_attributes(
            &target,
            &SetAttributesRequest {
                mtime: Some(target_mtime),
                ..Default::default()
            },
        ),
    )?;
    ensure_eq!(
        metadata(provider, &target)?.mtime,
        Some(target_mtime),
        "metadata must reflect the updated modification time"
    );
    ensure_bytes_eq(
        "file contents after set_attributes",
        &read_file(provider, &target)?,
        &body,
    )?;
    ensure_bytes_eq(
        "neighbour contents after set_attributes",
        &read_file(provider, &neighbour)?,
        b"neighbour",
    )?;

    expect_err(
        "set_attributes(mtime) on a missing path",
        provider.set_attributes(
            &missing,
            &SetAttributesRequest {
                mtime: Some(target_mtime),
                ..Default::default()
            },
        ),
        "NotFound",
    )?;
    expect_err(
        "empty set_attributes patch on a missing path",
        provider.set_attributes(&missing, &SetAttributesRequest::default()),
        "NotFound",
    )?;

    let caps = provider.capabilities();
    if !caps.set_windows_attrs {
        expect_err(
            "set_attributes with unsupported Windows flag must fail closed",
            provider.set_attributes(
                &target,
                &SetAttributesRequest {
                    mtime: Some(1_700_000_999),
                    hidden: Some(true),
                    ..Default::default()
                },
            ),
            "Unsupported",
        )?;
        ensure_eq!(
            metadata(provider, &target)?.mtime,
            Some(target_mtime),
            "refused set_attributes must not partially apply mtime"
        );
    }
    if !caps.set_posix_mode {
        expect_err(
            "set_attributes with unsupported posix_mode must fail closed",
            provider.set_attributes(
                &target,
                &SetAttributesRequest {
                    mtime: Some(1_700_000_999),
                    posix_mode: Some(0o644),
                    ..Default::default()
                },
            ),
            "Unsupported",
        )?;
        ensure_eq!(
            metadata(provider, &target)?.mtime,
            Some(target_mtime),
            "refused set_attributes must not partially apply mtime"
        );
    } else {
        expect_err(
            "set_attributes with out-of-range posix_mode must fail with InvalidInput",
            provider.set_attributes(
                &target,
                &SetAttributesRequest {
                    mtime: Some(1_700_000_999),
                    posix_mode: Some(0o10000),
                    ..Default::default()
                },
            ),
            "InvalidInput",
        )?;
        ensure_eq!(
            metadata(provider, &target)?.mtime,
            Some(target_mtime),
            "invalid posix_mode must not partially apply mtime"
        );
    }

    Ok(())
}

// ------------------------------------------------------------- the table ---

fn link_contract(provider: &dyn VfsProvider, _: &Expectations) -> CaseResult {
    use quickthorn_vfs::{LinkKind, LinkTarget};
    let caps = provider.capabilities();
    let file = vp("/original")?;
    let folder = vp("/tree")?;
    let child = vp("/tree/child")?;
    let link = vp("/link")?;
    let tag = StagingTag::new("conformance").map_err(|e| e.to_string())?;
    if !caps.create_symlink && !caps.create_hardlink && !caps.create_junction {
        let target = LinkTarget {
            path: file,
            relative: None,
            staging_tag: tag,
        };
        for kind in [LinkKind::Symlink, LinkKind::Hardlink, LinkKind::Junction] {
            if !matches!(
                provider.create_link(&link, kind, &target),
                Err(VfsError::Unsupported { .. })
            ) {
                fail!("disabled link kind {kind:?} must return Unsupported");
            }
        }
        return Ok(());
    }
    write_file(provider, &file, b"keep")?;
    mkdir(provider, &folder)?;
    write_file(provider, &child, b"unchanged")?;
    for kind in [LinkKind::Symlink, LinkKind::Junction, LinkKind::Hardlink] {
        let target = LinkTarget {
            path: if kind == LinkKind::Hardlink {
                file.clone()
            } else {
                folder.clone()
            },
            relative: None,
            staging_tag: tag.clone(),
        };
        let result = provider.create_link(&link, kind, &target);
        if !caps.supports_link(kind) {
            if !matches!(result, Err(VfsError::Unsupported { .. })) {
                fail!("unsupported {kind:?}: {result:?}");
            }
            continue;
        }
        if cfg!(windows)
            && kind == LinkKind::Symlink
            && matches!(result, Err(VfsError::PrivilegeRequired { .. }))
        {
            if !matches!(
                provider.metadata_no_follow(&link),
                Err(VfsError::NotFound { .. })
            ) {
                fail!("privilege refusal left a link");
            }
            continue;
        }
        let created = result.map_err(|e| e.to_string())?;
        if !matches!(
            provider.create_link(&link, kind, &target),
            Err(VfsError::AlreadyExists { .. })
        ) {
            fail!("replaced occupied link");
        }
        let Some(guard) = created.guard else {
            provider
                .delete(&link, DeleteMode::Single)
                .map_err(|e| e.to_string())?;
            continue;
        };
        if kind == LinkKind::Hardlink {
            provider
                .delete(&file, DeleteMode::Single)
                .map_err(|e| e.to_string())?;
            if !matches!(
                provider.remove_link_guarded(&link, &guard),
                Err(VfsError::StaleLink { .. })
            ) || read_file(provider, &link)? != b"keep"
            {
                fail!("lost the last file name");
            }
        } else {
            provider
                .remove_link_guarded(&link, &guard)
                .map_err(|e| e.to_string())?;
            if read_file(provider, &child)? != b"unchanged" {
                fail!("modified target tree");
            }
            mkdir(provider, &link)?;
            if provider.remove_link_guarded(&link, &guard).is_ok()
                || !metadata(provider, &link)?.is_dir()
            {
                fail!("removed replacement");
            }
            provider
                .delete(&link, DeleteMode::Single)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Every case, in execution order.
pub(super) const CASES: &[Case] = &[
    Case {
        name: "link_contract",
        requirement: REQ_CAPABILITIES,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::Mkdir,
            Capability::Delete,
            Capability::Metadata,
        ],
        run: link_contract,
    },
    Case {
        name: "capability_flags_are_obligations",
        requirement: REQ_CAPABILITIES,
        requires: &[],
        run: capability_flags_are_obligations,
    },
    Case {
        name: "new_capability_methods_fail_closed_when_their_flags_are_false",
        requirement: REQ_CAPABILITIES,
        requires: &[],
        run: new_capability_methods_fail_closed_when_flag_is_false,
    },
    Case {
        name: "write_read_round_trip_is_byte_exact",
        requirement: REQ_STREAMING,
        requires: &[Capability::Write, Capability::Read, Capability::Metadata],
        run: write_read_round_trip_is_byte_exact,
    },
    Case {
        name: "same_size_file_edit_invalidates_a_mutation_proof",
        requirement: REQ_MUTATION_PROOF,
        requires: &[
            Capability::StrongMutationProof,
            Capability::Write,
            Capability::Read,
        ],
        run: same_size_file_edit_invalidates_a_mutation_proof,
    },
    Case {
        name: "directory_child_set_mutation_invalidates_a_mutation_proof",
        requirement: REQ_MUTATION_PROOF,
        requires: &[
            Capability::StrongMutationProof,
            Capability::Mkdir,
            Capability::Write,
        ],
        run: directory_child_set_mutation_invalidates_a_mutation_proof,
    },
    Case {
        name: "guarded_delete_refuses_stale_state_and_preserves_changed_bytes",
        requirement: REQ_MUTATION_PROOF,
        requires: &[
            Capability::StrongMutationProof,
            Capability::Delete,
            Capability::Write,
            Capability::Read,
        ],
        run: guarded_delete_refuses_stale_state_and_preserves_changed_bytes,
    },
    Case {
        name: "guarded_delete_with_a_matching_proof_removes_the_entry",
        requirement: REQ_MUTATION_PROOF,
        requires: &[
            Capability::StrongMutationProof,
            Capability::Delete,
            Capability::Write,
            Capability::Read,
        ],
        run: guarded_delete_with_a_matching_proof_removes_the_entry,
    },
    Case {
        name: "guarded_recursive_directory_delete_is_refused",
        requirement: REQ_MUTATION_PROOF,
        requires: &[
            Capability::StrongMutationProof,
            Capability::Delete,
            Capability::Mkdir,
            Capability::Metadata,
        ],
        run: guarded_recursive_directory_delete_is_refused,
    },
    Case {
        name: "stashing_and_restoring_a_destination_is_private_and_byte_exact",
        requirement: REQ_UNDO_BACKUP,
        requires: &[
            Capability::UndoBackup,
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: stashing_and_restoring_a_destination_is_private_and_byte_exact,
    },
    Case {
        name: "occupied_restore_refuses_without_losing_either_entry",
        requirement: REQ_UNDO_BACKUP,
        requires: &[
            Capability::UndoBackup,
            Capability::Write,
            Capability::Read,
            Capability::Delete,
        ],
        run: occupied_restore_refuses_without_losing_either_entry,
    },
    Case {
        name: "exact_tag_cleanup_preserves_another_backup_and_a_user_lookalike",
        requirement: REQ_UNDO_BACKUP,
        requires: &[
            Capability::UndoBackup,
            Capability::Write,
            Capability::Read,
            Capability::List,
        ],
        run: exact_tag_cleanup_preserves_another_backup_and_a_user_lookalike,
    },
    Case {
        name: "ancestor_rename_carries_exact_backup_ownership",
        requirement: REQ_UNDO_BACKUP,
        requires: &[
            Capability::UndoBackup,
            Capability::Rename,
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
        ],
        run: ancestor_rename_carries_exact_backup_ownership,
    },
    Case {
        name: "a_tagged_write_publishes_exactly_what_an_untagged_one_would",
        requirement: REQ_STAGING_TAG,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: a_tagged_write_publishes_exactly_what_an_untagged_one_would,
    },
    Case {
        name: "discarding_an_incomplete_write_that_was_never_started_is_ok",
        requirement: REQ_DISCARD,
        requires: &[Capability::Write, Capability::Read, Capability::List],
        run: discarding_an_incomplete_write_that_was_never_started_is_ok,
    },
    Case {
        name: "discarding_never_touches_a_published_destination",
        requirement: REQ_DISCARD,
        requires: &[Capability::Write, Capability::Read, Capability::List],
        run: discarding_never_touches_a_published_destination,
    },
    Case {
        name: "discarding_one_tag_leaves_another_tags_write_publishable",
        requirement: REQ_DISCARD,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::AtomicPublish,
        ],
        run: discarding_one_tag_leaves_another_tags_write_publishable,
    },
    Case {
        name: "a_large_write_is_accepted_across_many_chunks",
        requirement: REQ_STREAMING,
        requires: &[Capability::Write, Capability::Read, Capability::Metadata],
        run: a_large_write_is_accepted_across_many_chunks,
    },
    Case {
        name: "an_in_flight_destination_is_invisible_to_every_operation",
        requirement: REQ_ATOMIC,
        requires: &[
            Capability::Write,
            Capability::AtomicPublish,
            Capability::List,
            Capability::Metadata,
            Capability::Read,
        ],
        run: an_in_flight_destination_is_invisible_to_every_operation,
    },
    Case {
        name: "an_abandoned_write_leaves_no_entry_and_no_enumerable_temporary",
        requirement: REQ_ATOMIC,
        requires: &[
            Capability::Write,
            Capability::AtomicPublish,
            Capability::List,
            Capability::Metadata,
            Capability::Read,
        ],
        run: an_abandoned_write_leaves_no_entry_and_no_enumerable_temporary,
    },
    Case {
        name: "an_abandoned_overwrite_leaves_the_original_content_intact",
        requirement: REQ_ATOMIC,
        requires: &[
            Capability::Write,
            Capability::AtomicPublish,
            Capability::Read,
            Capability::Metadata,
        ],
        run: an_abandoned_overwrite_leaves_the_original_content_intact,
    },
    Case {
        name: "completing_a_write_publishes_the_whole_content",
        requirement: REQ_ATOMIC,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: completing_a_write_publishes_the_whole_content,
    },
    Case {
        name: "a_publish_over_a_path_that_became_a_directory_is_refused",
        requirement: REQ_ATOMIC,
        requires: &[
            Capability::Write,
            Capability::AtomicPublish,
            Capability::Mkdir,
            Capability::Metadata,
            Capability::List,
        ],
        run: a_publish_over_a_path_that_became_a_directory_is_refused,
    },
    Case {
        name: "a_no_replace_write_reports_an_occupant_created_mid_write",
        requirement: REQ_NO_REPLACE,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: a_no_replace_write_reports_an_occupant_created_mid_write,
    },
    Case {
        name: "a_no_replace_write_to_a_free_destination_publishes_normally",
        requirement: REQ_NO_REPLACE,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: a_no_replace_write_to_a_free_destination_publishes_normally,
    },
    Case {
        name: "a_default_write_over_an_existing_file_replaces_it_atomically",
        requirement: REQ_NO_REPLACE,
        requires: &[
            Capability::Write,
            Capability::AtomicPublish,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: a_default_write_over_an_existing_file_replaces_it_atomically,
    },
    Case {
        name: "a_no_replace_fast_copy_never_replaces_an_occupant",
        requirement: REQ_NO_REPLACE,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: a_no_replace_fast_copy_never_replaces_an_occupant,
    },
    Case {
        name: "mkdir_creates_one_empty_directory",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Mkdir, Capability::List, Capability::Metadata],
        run: mkdir_creates_one_empty_directory,
    },
    Case {
        name: "mkdir_onto_an_existing_directory_is_refused",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
            Capability::List,
        ],
        run: mkdir_onto_an_existing_directory_is_refused,
    },
    Case {
        name: "mkdir_onto_an_existing_file_is_refused_and_leaves_it_intact",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
            Capability::Metadata,
        ],
        run: mkdir_onto_an_existing_file_is_refused_and_leaves_it_intact,
    },
    Case {
        name: "mkdir_is_not_recursive",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Mkdir, Capability::Write, Capability::List],
        run: mkdir_is_not_recursive,
    },
    Case {
        name: "mkdir_under_a_file_is_not_a_directory",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Mkdir, Capability::Write, Capability::List],
        run: mkdir_under_a_file_is_not_a_directory,
    },
    Case {
        name: "single_delete_removes_a_file",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Delete,
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: single_delete_removes_a_file,
    },
    Case {
        name: "single_delete_removes_an_empty_directory",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Delete, Capability::Mkdir, Capability::List],
        run: single_delete_removes_an_empty_directory,
    },
    Case {
        name: "single_delete_refuses_a_populated_directory",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Delete,
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
            Capability::List,
        ],
        run: single_delete_refuses_a_populated_directory,
    },
    Case {
        name: "recursive_delete_removes_the_whole_tree",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Delete,
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: recursive_delete_removes_the_whole_tree,
    },
    Case {
        name: "deleting_a_missing_path_is_not_found_in_both_modes",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Delete, Capability::Write, Capability::List],
        run: deleting_a_missing_path_is_not_found_in_both_modes,
    },
    Case {
        name: "deleting_the_provider_root_is_refused",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Delete, Capability::Write, Capability::List],
        run: deleting_the_provider_root_is_refused,
    },
    Case {
        name: "rename_moves_a_file_with_its_content",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Rename,
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: rename_moves_a_file_with_its_content,
    },
    Case {
        name: "rename_moves_a_directory_with_everything_beneath_it",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Rename,
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: rename_moves_a_directory_with_everything_beneath_it,
    },
    Case {
        name: "rename_over_an_existing_destination_matches_the_declaration",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Rename,
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: rename_over_an_existing_destination_matches_the_declaration,
    },
    Case {
        name: "rename_over_existing_declaration_matches_the_settled_contract",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Rename],
        run: rename_over_existing_declaration_matches_the_settled_contract,
    },
    Case {
        name: "rename_with_overwrite_replaces_a_file_but_never_a_directory",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Rename,
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
            Capability::Metadata,
        ],
        run: rename_with_overwrite_replaces_a_file_but_never_a_directory,
    },
    Case {
        name: "renaming_a_path_onto_itself_is_a_no_op",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Rename,
            Capability::Write,
            Capability::Read,
            Capability::List,
        ],
        run: renaming_a_path_onto_itself_is_a_no_op,
    },
    Case {
        name: "renaming_a_directory_into_its_own_descendant_is_refused",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Rename,
            Capability::Mkdir,
            Capability::Write,
            Capability::Read,
            Capability::List,
        ],
        run: renaming_a_directory_into_its_own_descendant_is_refused,
    },
    Case {
        name: "renaming_a_missing_source_is_not_found",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Rename, Capability::Write, Capability::List],
        run: renaming_a_missing_source_is_not_found,
    },
    Case {
        name: "renaming_the_provider_root_is_refused",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Rename, Capability::Write, Capability::List],
        run: renaming_the_provider_root_is_refused,
    },
    Case {
        name: "writing_over_an_existing_file_replaces_content_and_size",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: writing_over_an_existing_file_replaces_content_and_size,
    },
    Case {
        name: "writing_a_directory_is_refused",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::Write,
            Capability::Mkdir,
            Capability::Read,
            Capability::List,
        ],
        run: writing_a_directory_is_refused,
    },
    Case {
        name: "writing_into_a_missing_parent_is_not_found",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Write, Capability::List],
        run: writing_into_a_missing_parent_is_not_found,
    },
    Case {
        name: "reading_a_missing_path_or_a_directory_is_refused",
        requirement: REQ_SEMANTICS,
        requires: &[Capability::Read, Capability::Mkdir],
        run: reading_a_missing_path_or_a_directory_is_refused,
    },
    Case {
        name: "names_differing_only_in_case_match_the_declaration",
        requirement: REQ_ONE_SUITE,
        requires: &[Capability::Write, Capability::Read, Capability::List],
        run: names_differing_only_in_case_match_the_declaration,
    },
    Case {
        name: "reserved_names_are_refused_and_others_are_creatable",
        requirement: REQ_ONE_SUITE,
        requires: &[Capability::Write, Capability::Read, Capability::List],
        run: reserved_names_are_refused_and_others_are_creatable,
    },
    Case {
        name: "a_long_path_behaves_as_declared",
        requirement: REQ_ONE_SUITE,
        requires: &[
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Mkdir,
        ],
        run: a_long_path_behaves_as_declared,
    },
    Case {
        name: "fast_copy_round_trip_is_byte_exact",
        requirement: REQ_FAST_COPY,
        requires: &[
            Capability::FastCopy,
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
        ],
        run: fast_copy_round_trip_is_byte_exact,
    },
    Case {
        name: "cancelled_fast_copy_leaves_no_destination_or_enumerable_temporary",
        requirement: REQ_FAST_COPY,
        requires: &[
            Capability::FastCopy,
            Capability::Write,
            Capability::Read,
            Capability::List,
            Capability::Metadata,
            Capability::AtomicPublish,
        ],
        run: cancelled_fast_copy_leaves_no_destination_or_enumerable_temporary,
    },
    Case {
        name: "set_attributes_updates_mtime_and_preserves_contents",
        requirement: REQ_SEMANTICS,
        requires: &[
            Capability::SetMtime,
            Capability::Write,
            Capability::Read,
            Capability::Metadata,
        ],
        run: set_attributes_updates_mtime_and_preserves_contents,
    },
];
