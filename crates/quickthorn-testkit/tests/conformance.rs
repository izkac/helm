//! `FakeVfs` against the shared write-side conformance suite — and the proof
//! that the suite discriminates.
//!
//! Two halves, and the second is the one that matters:
//!
//! 1. **Registration** (task 5.2/5.3). `FakeVfs` runs every case with no skips
//!    at all. Alongside it run four more honest providers whose only purpose
//!    is to exercise the branches `FakeVfs` cannot reach on its own — a
//!    case-insensitive medium, one with reserved names and a path limit, one
//!    that supports nothing, and one that can read a medium but never add to
//!    it — because a declared difference nothing ever declares, and a skip
//!    nothing ever takes, are mechanisms that have never been run.
//! 2. **Discrimination** (task 5.4). Thin wrappers delegate to `FakeVfs` and
//!    each break exactly one covered semantic. The suite must fail **that
//!    provider, on that case**, and keep passing `FakeVfs` in the same test.
//!    Without this half, a suite that asserted nothing would look identical
//!    to one that asserts everything.
//!
//! An integration test, not a `#[cfg(test)]` module, so the suite is exercised
//! through exactly the public surface `quickthorn-vfs` will use for `LocalProvider`.

use std::sync::Arc;

use quickthorn_testkit::conformance::{
    self, CaseSensitivity, CaseStatus, ConformanceReport, Expectations, ProviderInstance,
    ProviderUnderTest, RenameOverExisting,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, DeleteMode, GuardedDeleteOutcome, ListOptions, ListingStream, Metadata,
    MutationProof, ReadHandle, RenameOptions, Result as VfsResult, SetAttributesRequest,
    UndoBackupTag, VPath, VfsError, VfsName, VfsProvider, WatchStream, WriteHandle, WriteOptions,
    WriteSink,
};

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct ProofEnvelope {
    proof: MutationProof,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct UndoTagEnvelope {
    tag: UndoBackupTag,
}

/// The file the capability case plants one directory down.
///
/// The wrappers below damage **this** entry rather than a root-level one, so
/// that the suite's medium fingerprint only sees the damage if it recurses.
/// If the case ever stops planting it, the damage becomes a no-op, those
/// wrappers turn conformant, and their tests fail — which is the failure mode
/// worth having.
fn nested_fixture() -> VPath {
    VPath::from_segments(vec![
        VfsName::from("caps_fixture_dir"),
        VfsName::from("nested.bin"),
    ])
}

// ------------------------------------------------------------- delegation ---

/// Emit `VfsProvider` methods that forward to `self.0`.
///
/// Each divergent wrapper below lists the operations it forwards and then
/// writes out the **one** it breaks, so the break is visible in the impl block
/// rather than buried in a diff against a hand-copied delegation.
macro_rules! delegate {
    (capabilities) => {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                create_symlink:false,create_hardlink:false,create_junction:false,metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.0.capabilities()
            }
        }
        fn capabilities_at(&self, path: &VPath) -> VfsResult<Capabilities> {
            self.0.capabilities_at(path).map(|capabilities| Capabilities { create_symlink:false,create_hardlink:false,create_junction:false,metadata_no_follow: false, read_bounded_no_follow: false, ..capabilities })
        }
        delegate!(proof_backup);
    };
    (list) => {
        fn list(&self, path: &VPath, opts: ListOptions) -> VfsResult<ListingStream> {
            self.0.list(path, opts)
        }
    };
    (metadata) => {
        fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
            self.0.metadata(path)
        }
    };
    (read) => {
        fn read(&self, path: &VPath) -> VfsResult<ReadHandle> {
            self.0.read(path)
        }
    };
    (write) => {
        fn write(&self, path: &VPath, opts: WriteOptions) -> VfsResult<WriteHandle> {
            self.0.write(path, opts)
        }
    };
    (mkdir) => {
        fn mkdir(&self, path: &VPath) -> VfsResult<()> {
            self.0.mkdir(path)
        }
    };
    (delete) => {
        fn delete(&self, path: &VPath, mode: DeleteMode) -> VfsResult<()> {
            self.0.delete(path, mode)
        }
    };
    (rename) => {
        fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> VfsResult<()> {
            self.0.rename(from, to, opts)
        }
    };
    (watch) => {
        fn watch(&self, path: &VPath) -> VfsResult<WatchStream> {
            self.0.watch(path)
        }
    };
    (proof_backup) => {
        fn capture_mutation_proof(&self, path: &VPath) -> VfsResult<MutationProof> {
            self.0.capture_mutation_proof(path)
        }
        fn mutation_proof_matches(
            &self,
            path: &VPath,
            proof: &MutationProof,
        ) -> VfsResult<bool> {
            self.0.mutation_proof_matches(path, proof)
        }
        fn delete_if_proof_matches(
            &self,
            path: &VPath,
            mode: DeleteMode,
            proof: &MutationProof,
            tag: &UndoBackupTag,
        ) -> VfsResult<GuardedDeleteOutcome> {
            self.0.delete_if_proof_matches(path, mode, proof, tag)
        }
        fn stash_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
            self.0.stash_undo_backup(dest, tag)
        }
        fn restore_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
            self.0.restore_undo_backup(dest, tag)
        }
        fn discard_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
            self.0.discard_undo_backup(dest, tag)
        }
        fn set_attributes(&self, path: &VPath, req: &SetAttributesRequest) -> VfsResult<()> {
            self.0.set_attributes(path, req)
        }
    };
    ($($op:ident),+ $(,)?) => {
        $( delegate!($op); )+
    };
}

// --------------------------------------------------------- honest providers ---

fn fake_vfs() -> ProviderUnderTest {
    ProviderUnderTest::new("FakeVfs", Expectations::default(), || {
        ProviderInstance::new(Box::new(FakeVfs::empty()))
    })
}

/// Cases that need `capabilities().fast_copy` — FakeVfs stays generic-only
/// (F75), so these skip by design when the medium under test is FakeVfs.
const FAKE_VFS_FAST_COPY_SKIPS: &[&str] = &[
    "fast_copy_round_trip_is_byte_exact",
    "cancelled_fast_copy_leaves_no_destination_or_enumerable_temporary",
];

fn assert_fake_vfs_conformant(report: &ConformanceReport) {
    report.assert_conformant_with_skips(FAKE_VFS_FAST_COPY_SKIPS);
}

/// A medium that folds names to lower case, declaring itself insensitive.
///
/// Not a divergent provider by itself — it is the only way, with no real
/// case-insensitive filesystem registered yet, to run the
/// [`CaseSensitivity::Insensitive`] branch at all. Registered a second time
/// further down with a *false* declaration, which is what proves the branch
/// discriminates rather than merely existing.
struct CaseFolding(FakeVfs);

impl CaseFolding {
    fn fold(path: &VPath) -> VPath {
        VPath::from_segments(
            path.segments()
                .iter()
                .map(|segment| VfsName::from(segment.display().to_lowercase().as_str()))
                .collect(),
        )
    }
}

impl VfsProvider for CaseFolding {
    delegate!(capabilities);

    fn list(&self, path: &VPath, opts: ListOptions) -> VfsResult<ListingStream> {
        self.0.list(&Self::fold(path), opts)
    }
    fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
        self.0.metadata(&Self::fold(path))
    }
    fn read(&self, path: &VPath) -> VfsResult<ReadHandle> {
        self.0.read(&Self::fold(path))
    }
    fn write(&self, path: &VPath, opts: WriteOptions) -> VfsResult<WriteHandle> {
        self.0.write(&Self::fold(path), opts)
    }
    fn mkdir(&self, path: &VPath) -> VfsResult<()> {
        self.0.mkdir(&Self::fold(path))
    }
    fn delete(&self, path: &VPath, mode: DeleteMode) -> VfsResult<()> {
        self.0.delete(&Self::fold(path), mode)
    }
    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> VfsResult<()> {
        self.0.rename(&Self::fold(from), &Self::fold(to), opts)
    }
    fn watch(&self, path: &VPath) -> VfsResult<WatchStream> {
        self.0.watch(&Self::fold(path))
    }
}

/// A medium with the two constraints a real platform imposes: names it refuses
/// outright, and a length past which it will not go.
///
/// Exists for the same reason as [`CaseFolding`]: without it, the
/// `reserved_names` and `max_path_len` branches would be declared and never
/// taken, and group 6 would inherit a mechanism nobody had run.
struct Picky(FakeVfs);

impl Picky {
    const RESERVED: &'static [&'static str] = &["con"];
    const MAX_PATH_LEN: usize = 64;

    fn refuse(path: &VPath) -> Option<VfsError> {
        let display = path.display();
        if display.chars().count() > Self::MAX_PATH_LEN {
            return Some(VfsError::InvalidInput {
                message: format!(
                    "{display} is longer than this provider's {} character limit",
                    Self::MAX_PATH_LEN
                ),
            });
        }
        let reserved = path
            .segments()
            .last()
            .is_some_and(|name| Self::RESERVED.contains(&name.display().as_str()));
        reserved.then(|| VfsError::InvalidInput {
            message: format!("{display} names a reserved device"),
        })
    }
}

impl VfsProvider for Picky {
    delegate!(capabilities, list, metadata, read, delete, rename, watch);

    fn write(&self, path: &VPath, opts: WriteOptions) -> VfsResult<WriteHandle> {
        match Self::refuse(path) {
            Some(err) => Err(err),
            None => self.0.write(path, opts),
        }
    }

    fn mkdir(&self, path: &VPath) -> VfsResult<()> {
        match Self::refuse(path) {
            Some(err) => Err(err),
            None => self.0.mkdir(path),
        }
    }
}

/// A provider that implements only `capabilities`, reporting every flag false.
///
/// The other half of "capability flags are obligations": every trait default
/// must refuse, having changed nothing, and every case that needs a flag must
/// report a **named** skip rather than quietly not running.
struct SupportsNothing;

impl VfsProvider for SupportsNothing {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
}

/// A read-only medium: it can be enumerated and read, and nothing can be put
/// into it.
///
/// The shape a Phase-4 archive provider will have, and the only way to reach
/// the capability case's "this flag is true but there is no entry to exercise
/// it against" skip — a registered provider starts over an *empty* medium, so
/// a provider that cannot write can never produce one.
struct ReadsButCannotWrite(FakeVfs);

impl VfsProvider for ReadsButCannotWrite {
    delegate!(list, metadata, read);

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            read: true,
            ..Capabilities::default()
        }
    }
}

// -------------------------------------------------------------- divergence ---

/// `mkdir` succeeds onto a path that already exists.
///
/// Breaks: "mkdir refuses an existing path" — the failure that hands a caller
/// a directory it does not have.
struct MkdirOntoExistingSucceeds(FakeVfs);

impl VfsProvider for MkdirOntoExistingSucceeds {
    delegate!(
        capabilities,
        list,
        metadata,
        read,
        write,
        delete,
        rename,
        watch
    );

    fn mkdir(&self, path: &VPath) -> VfsResult<()> {
        if self.0.metadata(path).is_ok() {
            return Ok(());
        }
        self.0.mkdir(path)
    }
}

/// `rename` silently replaces an existing destination, POSIX-style.
///
/// Breaks: "rename across an existing destination behaves as specified" — the
/// platform default the contract deliberately does not inherit.
struct RenameClobbersDestination(FakeVfs);

impl VfsProvider for RenameClobbersDestination {
    delegate!(
        capabilities,
        list,
        metadata,
        read,
        write,
        mkdir,
        delete,
        watch
    );

    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> VfsResult<()> {
        // Only the default path is broken: `overwrite` still goes through the
        // conformant implementation, so this wrapper diverges on exactly one
        // semantic rather than on two at once.
        if !opts.overwrite && from != to && self.0.metadata(to).is_ok() {
            self.0.delete(to, DeleteMode::Single)?;
        }
        self.0.rename(from, to, opts)
    }
}

/// `write` publishes an empty file at the destination the moment it is opened.
///
/// Breaks: "a destination is never observable before it is complete" — and,
/// in passing, the promise that an abandoned overwrite leaves the original
/// intact, which is the same defect seen from the user's side.
struct WritePublishesBeforeFinish(FakeVfs);

impl VfsProvider for WritePublishesBeforeFinish {
    delegate!(
        capabilities,
        list,
        metadata,
        read,
        mkdir,
        delete,
        rename,
        watch
    );

    fn write(&self, path: &VPath, opts: WriteOptions) -> VfsResult<WriteHandle> {
        // Open-and-publish first, so every open-time error the contract
        // specifies still surfaces here rather than being masked by the break.
        self.0.write(path, WriteOptions::default())?.finish()?;
        self.0.write(path, opts)
    }
}

/// `delete` removes a populated directory even in the non-recursive mode.
///
/// Breaks: "non-recursive delete refuses a populated directory".
struct SingleDeleteRemovesPopulatedDirectory(FakeVfs);

impl VfsProvider for SingleDeleteRemovesPopulatedDirectory {
    delegate!(
        capabilities,
        list,
        metadata,
        read,
        write,
        mkdir,
        rename,
        watch
    );

    fn delete(&self, path: &VPath, _mode: DeleteMode) -> VfsResult<()> {
        self.0.delete(path, DeleteMode::Recursive)
    }
}

/// Reports `write: false` — honestly — and creates the destination before
/// returning the refusal.
///
/// Breaks: the second half of "an unimplemented operation is refused, not
/// faked" — *and performs no partial work*. The error is exactly right, which
/// is what makes this the one divergence a suite checking only the returned
/// value cannot see.
struct RefusesWriteAfterCreatingIt(FakeVfs);

impl VfsProvider for RefusesWriteAfterCreatingIt {
    delegate!(list, metadata, mkdir);

    fn capabilities(&self) -> Capabilities {
        // Everything else keeps the trait defaults, which refuse properly.
        Capabilities {
            list: true,
            metadata: true,
            mkdir: true,
            ..Capabilities::default()
        }
    }

    fn write(&self, path: &VPath, _opts: WriteOptions) -> VfsResult<WriteHandle> {
        self.0.write(path, WriteOptions::default())?.finish()?;
        Err(VfsError::Unsupported { op: "write" })
    }
}

/// `write` silently drops everything past 4 KiB while claiming it landed.
///
/// Breaks: "the completed file contains exactly the bytes offered, in order".
/// A bounded buffer that reports the full offer is the most ordinary way for a
/// provider to lose data, and it is invisible to every assertion except a
/// byte-for-byte comparison.
struct TruncatesLargeWrites(FakeVfs);

impl TruncatesLargeWrites {
    const CAP: usize = 4096;
}

/// Passes bytes through to the real handle until `remaining` runs out, then
/// keeps reporting them as accepted.
struct CappedSink {
    inner: Option<WriteHandle>,
    remaining: usize,
}

impl WriteSink for CappedSink {
    fn write_chunk(&mut self, buf: &[u8]) -> VfsResult<usize> {
        let Some(handle) = self.inner.as_mut() else {
            return Err(VfsError::Other {
                message: "capped sink used after completion".to_owned(),
            });
        };
        let take = buf.len().min(self.remaining);
        if take > 0 {
            handle.write_all(&buf[..take])?;
            self.remaining -= take;
        }
        // The lie: the whole offer is reported as accepted.
        Ok(buf.len())
    }

    fn finish(&mut self) -> VfsResult<()> {
        match self.inner.take() {
            Some(handle) => handle.finish(),
            None => Ok(()),
        }
    }

    fn abandon(&mut self) {
        // Dropping the inner handle abandons it, which is the whole point of
        // `WriteHandle`'s own `Drop`.
        self.inner.take();
    }
}

impl VfsProvider for TruncatesLargeWrites {
    delegate!(
        capabilities,
        list,
        metadata,
        read,
        mkdir,
        delete,
        rename,
        watch
    );

    fn write(&self, path: &VPath, opts: WriteOptions) -> VfsResult<WriteHandle> {
        let inner = self.0.write(path, opts)?;
        Ok(WriteHandle::new(Box::new(CappedSink {
            inner: Some(inner),
            remaining: Self::CAP,
        })))
    }
}

/// Reports `watch: false` — honestly — and corrupts a file, in place and at
/// its original length, on the way to the refusal.
///
/// Breaks the same rule as [`RefusesWriteAfterCreatingIt`], but through the
/// one damage class an entry listing cannot show: nothing appears, nothing
/// disappears, nothing changes size or kind. Only a **content digest** of a
/// file **one directory down** separates the medium before from the medium
/// after, so this wrapper is what makes both the digest and the fingerprint's
/// recursion load-bearing.
///
/// `watch` is the operation it refuses because no case requires that flag: the
/// provider therefore skips nothing, and the whole report stays pinnable.
struct CorruptsWhatItRefusesToWatch(FakeVfs);

impl CorruptsWhatItRefusesToWatch {
    /// Rewrite the nested fixture with the same number of different bytes.
    ///
    /// Errors are swallowed on purpose: if the case stopped planting that
    /// file, this wrapper becomes conformant and its test fails — much louder
    /// than a corruption that quietly had nothing to corrupt.
    fn corrupt(&self) -> VfsResult<()> {
        let path = nested_fixture();
        let mut bytes = self.0.read(&path)?.read_to_end()?;
        for byte in &mut bytes {
            *byte ^= 0xff;
        }
        let mut handle = self.0.write(&path, WriteOptions::default())?;
        handle.write_all(&bytes)?;
        handle.finish()
    }
}

impl VfsProvider for CorruptsWhatItRefusesToWatch {
    delegate!(list, metadata, read, write, mkdir, delete, rename);
    delegate!(proof_backup);

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            watch: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.0.capabilities()
        }
    }

    fn watch(&self, _path: &VPath) -> VfsResult<WatchStream> {
        let _ = self.corrupt();
        Err(VfsError::Unsupported { op: "watch" })
    }
}

/// The same shape, against a file it will not let anyone read back.
///
/// A file that lists and stats but cannot be opened is ordinary on a real
/// filesystem (mode `000`), and for such a file every digest degrades to
/// `<unreadable: …>`. The **size** recorded on the entry line is then the only
/// thing left that can notice this refusal truncated it — which is exactly the
/// claim the fingerprint's documentation makes, held to account.
struct TruncatesWhatItRefusesToWatch(FakeVfs);

impl TruncatesWhatItRefusesToWatch {
    fn truncate(&self) -> VfsResult<()> {
        let path = nested_fixture();
        let size = self.0.metadata(&path)?.size;
        let mut handle = self.0.write(&path, WriteOptions::default())?;
        handle.write_all(&vec![0u8; (size / 2) as usize])?;
        handle.finish()
    }
}

impl VfsProvider for TruncatesWhatItRefusesToWatch {
    delegate!(list, metadata, write, mkdir, delete, rename);
    delegate!(proof_backup);

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            watch: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.0.capabilities()
        }
    }

    fn read(&self, path: &VPath) -> VfsResult<ReadHandle> {
        if path == &nested_fixture() {
            return Err(VfsError::Io {
                message: format!("permission denied: {}", path.display()),
            });
        }
        self.0.read(path)
    }

    fn watch(&self, _path: &VPath) -> VfsResult<WatchStream> {
        let _ = self.truncate();
        Err(VfsError::Unsupported { op: "watch" })
    }
}

/// Refuses the right operation, having changed nothing — and names a
/// different operation in the refusal.
///
/// Breaks: "a caller can tell *this provider cannot do this* from *this
/// attempt failed* without parsing an error message". A caller branching on
/// `Unsupported { op }` to grey out a command greys out the wrong one.
struct MisnamesTheOperationItRefuses(FakeVfs);

impl VfsProvider for MisnamesTheOperationItRefuses {
    delegate!(list, metadata, read, write, mkdir, delete, rename);
    delegate!(proof_backup);

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            watch: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.0.capabilities()
        }
    }

    fn watch(&self, _path: &VPath) -> VfsResult<WatchStream> {
        Err(VfsError::Unsupported { op: "list" })
    }
}

/// `finish` clears a directory out of the way instead of refusing to publish
/// over it.
///
/// Breaks: the last of the atomic-publish assertions — a destination whose
/// name was taken by something else while the write was in flight. Its own
/// wrapper because a provider that publishes *early* can never reach those
/// assertions: it has already taken the name, so the case cannot even set up
/// the collision it exists to test.
struct PublishReplacesADirectory(Arc<FakeVfs>);

/// Passes bytes to a real handle, and clears the destination on the way out.
struct ClobberingSink {
    vfs: Arc<FakeVfs>,
    dest: VPath,
    inner: Option<WriteHandle>,
}

impl WriteSink for ClobberingSink {
    fn write_chunk(&mut self, buf: &[u8]) -> VfsResult<usize> {
        match self.inner.as_mut() {
            Some(handle) => handle.write(buf),
            None => Err(VfsError::Other {
                message: "clobbering sink used after completion".to_owned(),
            }),
        }
    }

    fn finish(&mut self) -> VfsResult<()> {
        // The break: the contract says a publish onto a directory fails and
        // leaves it alone.
        if self
            .vfs
            .metadata(&self.dest)
            .is_ok_and(|meta| meta.is_dir())
        {
            self.vfs.delete(&self.dest, DeleteMode::Recursive)?;
        }
        match self.inner.take() {
            Some(handle) => handle.finish(),
            None => Ok(()),
        }
    }

    fn abandon(&mut self) {
        self.inner.take();
    }
}

impl VfsProvider for PublishReplacesADirectory {
    delegate!(
        capabilities,
        list,
        metadata,
        read,
        mkdir,
        delete,
        rename,
        watch
    );

    fn write(&self, path: &VPath, opts: WriteOptions) -> VfsResult<WriteHandle> {
        let inner = self.0.write(path, opts)?;
        Ok(WriteHandle::new(Box::new(ClobberingSink {
            vfs: Arc::clone(&self.0),
            dest: path.clone(),
            inner: Some(inner),
        })))
    }
}

/// Stops copying past its buffer and pads the rest with zeroes, so the file
/// ends up the right length and holds none of the caller's data.
///
/// Breaks: "the bytes read back equal the bytes written" — the *hard* version
/// of it. [`TruncatesLargeWrites`] loses length as well as content, so a size
/// or a listing assertion can catch it; this one satisfies every assertion
/// about sizes, metadata and listings, and only a byte comparison is left.
///
/// It is also what holds the suite's `payload` helper to a non-constant
/// pattern: every case below fails purely on a payload comparison, so flatten
/// `payload` to zeroes and this provider becomes conformant on all of them.
struct FabricatesContentPastItsBuffer(FakeVfs);

impl FabricatesContentPastItsBuffer {
    const COPIES: usize = 256;
}

/// Copies bytes until `remaining` runs out, then writes zeroes in their place.
struct ZeroPaddingSink {
    inner: Option<WriteHandle>,
    remaining: usize,
}

impl WriteSink for ZeroPaddingSink {
    fn write_chunk(&mut self, buf: &[u8]) -> VfsResult<usize> {
        let Some(handle) = self.inner.as_mut() else {
            return Err(VfsError::Other {
                message: "zero-padding sink used after completion".to_owned(),
            });
        };
        let copied = buf.len().min(self.remaining);
        handle.write_all(&buf[..copied])?;
        self.remaining -= copied;
        // The lie: the rest of the offer is "accepted" as zeroes, so the file
        // reaches its full length with nothing of the caller's in it.
        handle.write_all(&vec![0u8; buf.len() - copied])?;
        Ok(buf.len())
    }

    fn finish(&mut self) -> VfsResult<()> {
        match self.inner.take() {
            Some(handle) => handle.finish(),
            None => Ok(()),
        }
    }

    fn abandon(&mut self) {
        self.inner.take();
    }
}

impl VfsProvider for FabricatesContentPastItsBuffer {
    delegate!(
        capabilities,
        list,
        metadata,
        read,
        mkdir,
        delete,
        rename,
        watch
    );

    fn write(&self, path: &VPath, opts: WriteOptions) -> VfsResult<WriteHandle> {
        let inner = self.0.write(path, opts)?;
        Ok(WriteHandle::new(Box::new(ZeroPaddingSink {
            inner: Some(inner),
            remaining: Self::COPIES,
        })))
    }
}

/// Declares an atomic-publish guarantee over a `write` it does not have.
///
/// Breaks: the flag's own meaning. `atomic_publish` qualifies *how* `write`
/// publishes, so claiming it without `write` describes nothing — and a caller
/// that reads the pair as "safe to copy into" would be reading a promise about
/// an operation that always refuses.
struct ClaimsAtomicPublishWithoutWrite;

impl VfsProvider for ClaimsAtomicPublishWithoutWrite {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            atomic_publish: true,
            ..Capabilities::default()
        }
    }
}

/// `delete` refuses a populated directory — with the wrong error.
///
/// Breaks: the error taxonomy. Nothing is destroyed and nothing is created;
/// only the variant changes, from the one `error.rs` says callers branch on
/// ("retry recursively, or ask the user") to one they can only match by
/// reading its text. Its own wrapper because it is the one divergence a suite
/// that merely checked `is_err()` would sail straight past.
struct MistypesItsErrors(FakeVfs);

impl VfsProvider for MistypesItsErrors {
    delegate!(
        capabilities,
        list,
        metadata,
        read,
        write,
        mkdir,
        rename,
        watch
    );

    fn delete(&self, path: &VPath, mode: DeleteMode) -> VfsResult<()> {
        self.0.delete(path, mode).map_err(|err| match err {
            VfsError::DirectoryNotEmpty { path } => VfsError::Io {
                message: format!("directory not empty: {path}"),
            },
            other => other,
        })
    }
}

// ------------------------------------------------------------------- tests ---

#[test]
fn fake_vfs_passes_every_case_except_fast_copy() {
    // FakeVfs deliberately does not advertise fast_copy; those two cases
    // skip by named capability. Everything else must pass — this is also
    // the assertion that no other case quietly stopped running.
    assert_fake_vfs_conformant(&conformance::run(&fake_vfs()));
}

#[test]
fn mutation_proof_is_a_fixed_size_serializable_value() {
    let envelope = ProofEnvelope {
        proof: MutationProof::new(7, [0x5a; 16]),
    };
    let encoded = toml::to_string(&envelope).expect("serialize mutation proof");
    let decoded: ProofEnvelope = toml::from_str(&encoded).expect("deserialize mutation proof");
    assert_eq!(decoded.proof, envelope.proof);
}

#[test]
fn undo_backup_tag_rejects_invalid_or_overlong_serialized_values() {
    let valid = UndoTagEnvelope {
        tag: UndoBackupTag::new("journal_exact-1").expect("valid undo tag"),
    };
    let encoded = toml::to_string(&valid).expect("serialize undo tag");
    let decoded: UndoTagEnvelope = toml::from_str(&encoded).expect("deserialize undo tag");
    assert_eq!(decoded.tag, valid.tag);

    assert!(
        toml::from_str::<UndoTagEnvelope>("tag = 'journal.bad'").is_err(),
        "deserialization must not sanitize a forbidden byte"
    );
    let overlong = "x".repeat(UndoBackupTag::MAX_LEN + 1);
    assert!(
        toml::from_str::<UndoTagEnvelope>(&format!("tag = '{overlong}'")).is_err(),
        "deserialization must enforce the same length bound as construction"
    );
}

#[test]
fn every_case_is_accounted_for_and_named_once() {
    let report = conformance::run(&fake_vfs());
    assert_eq!(
        report.outcomes.len(),
        conformance::cases().len(),
        "every registered case must produce an outcome"
    );

    let mut names: Vec<&str> = conformance::cases()
        .iter()
        .map(|case| case.name())
        .collect();
    names.sort_unstable();
    let unique = names.len();
    names.dedup();
    assert_eq!(unique, names.len(), "case names must be unique");

    // Every case cites the requirement it discharges, and between them they
    // cover every `vfs-write` requirement.
    let mut requirements: Vec<&str> = conformance::cases()
        .iter()
        .map(|case| case.requirement())
        .collect();
    requirements.sort_unstable();
    requirements.dedup();
    assert_eq!(
        requirements.len(),
        11,
        "the case table must cite all eleven covered requirements, got {requirements:?}"
    );
}

/// The `false` half of the capability contract, and the "no silent skips"
/// rule, in one provider: every write-side case must report a skip that names
/// the flag responsible, and exactly one case must still have something to
/// assert.
#[test]
fn a_provider_that_supports_nothing_refuses_everything_and_names_every_skip() {
    let under_test = ProviderUnderTest::new("SupportsNothing", Expectations::default(), || {
        ProviderInstance::new(Box::new(SupportsNothing))
    });
    let report = conformance::run(&under_test);

    assert_eq!(
        report.passed_case_names(),
        vec![
            "capability_flags_are_obligations",
            "new_capability_methods_fail_closed_when_their_flags_are_false",
        ],
        "only the capability cases can assert anything about a provider that offers nothing\n{}",
        report.render()
    );

    let expected_skips: Vec<&str> = conformance::cases()
        .iter()
        .map(|case| case.name())
        .filter(|name| {
            ![
                "capability_flags_are_obligations",
                "new_capability_methods_fail_closed_when_their_flags_are_false",
            ]
            .contains(name)
        })
        .collect();
    report.assert_conformant_with_skips(&expected_skips);

    for skip in report.skips() {
        let CaseStatus::Skipped { reason } = &skip.status else {
            unreachable!("filtered to skips");
        };
        assert!(
            reason.contains("capabilities()"),
            "a skip must name what turned the case off, got {reason:?} for {}",
            skip.case
        );
    }
}

/// A provider that can read a medium and not add to it.
///
/// The capability case's "true, but there is nothing to exercise it against"
/// skip exists for exactly this provider and was never reached: a registered
/// factory hands back an **empty** medium, so `read`, `rename` and `delete`
/// have an entry to work on only if `write` made one. The skip has to name the
/// flag it stranded, or a reader of the report cannot tell this from a case
/// that quietly stopped running.
#[test]
fn a_read_only_provider_skips_the_capability_case_naming_the_flag_it_stranded() {
    let under_test = ProviderUnderTest::new("ReadsButCannotWrite", Expectations::default(), || {
        ProviderInstance::new(Box::new(ReadsButCannotWrite(FakeVfs::empty())))
    });
    let report = conformance::run(&under_test);

    // The default-method case passes; everything else skips for want of a
    // capability or, for the main capability case, an entry to read.
    assert_eq!(
        report.passed_case_names(),
        vec!["new_capability_methods_fail_closed_when_their_flags_are_false"]
    );
    let expected_skips: Vec<&str> = conformance::cases()
        .iter()
        .map(|case| case.name())
        .filter(|name| *name != "new_capability_methods_fail_closed_when_their_flags_are_false")
        .collect();
    report.assert_conformant_with_skips(&expected_skips);

    let reason = report
        .skips()
        .into_iter()
        .find(|outcome| outcome.case == "capability_flags_are_obligations")
        .and_then(|outcome| match &outcome.status {
            CaseStatus::Skipped { reason } => Some(reason.clone()),
            _ => None,
        });
    assert!(
        reason
            .as_deref()
            .is_some_and(|reason| reason.contains("capabilities().read = true")),
        "the capability case must skip naming the flag it could not exercise, got {reason:?}\n{}",
        report.render()
    );
}

/// The [`CaseSensitivity::Insensitive`] branch, run for real.
#[test]
fn a_case_insensitive_provider_passes_by_asserting_the_other_outcome() {
    let under_test = ProviderUnderTest::new(
        "CaseFolding (declaring Insensitive)",
        Expectations {
            case_sensitivity: CaseSensitivity::Insensitive,
            ..Expectations::default()
        },
        || ProviderInstance::new(Box::new(CaseFolding(FakeVfs::empty()))),
    );
    conformance::run(&under_test).assert_conformant_with_skips(FAKE_VFS_FAST_COPY_SKIPS);
}

/// The `reserved_names` and `max_path_len` branches, run for real.
#[test]
fn a_provider_with_reserved_names_and_a_path_limit_passes_by_honouring_them() {
    let under_test = ProviderUnderTest::new(
        "Picky",
        Expectations {
            reserved_names: Picky::RESERVED.iter().map(|n| VfsName::from(*n)).collect(),
            max_path_len: Some(Picky::MAX_PATH_LEN),
            ..Expectations::default()
        },
        || ProviderInstance::new(Box::new(Picky(FakeVfs::empty()))),
    );
    conformance::run(&under_test).assert_conformant_with_skips(FAKE_VFS_FAST_COPY_SKIPS);
}

/// Assert that `case` failed **for the stated reason**, not merely that the
/// reason appears somewhere in the report.
///
/// Mutation-testing finding: checking the substring against the whole rendered
/// report let a message produced by a *different* case satisfy it, so a case
/// failing in its fixture rather than at its assertion went unnoticed.
fn assert_case_failed_mentioning(report: &ConformanceReport, case: &str, must_mention: &str) {
    let status = report
        .outcomes
        .iter()
        .find(|outcome| outcome.case == case)
        .map(|outcome| &outcome.status);
    let detail = match status {
        Some(CaseStatus::Failed { detail }) => Some(detail.as_str()),
        _ => None,
    };
    // One assertion for three ways to be wrong — no such case, the case did
    // not fail, or it failed for another reason — because each of them means
    // the same thing: this case is not the one carrying that reason.
    assert!(
        detail.is_some_and(|detail| detail.contains(must_mention)),
        "{case} must fail saying {must_mention:?}; its outcome was {status:?}\n{}",
        report.render()
    );
}

/// Task 5.4. Run the suite against a provider that breaks exactly one covered
/// semantic and against `FakeVfs` in the same test: the broken one must fail
/// the cases that cover that semantic **and nothing else**, and `FakeVfs` must
/// still pass everything.
///
/// `expected` pairs each failing case with a substring of the reason **that
/// case** must give. Both halves are pinned deliberately: "some case failed"
/// is satisfied by a suite that fails everything for everyone, and "the report
/// mentions the reason somewhere" is satisfied by a case that fell over in its
/// fixture while a neighbour produced the string.
fn assert_discriminates(under_test: ProviderUnderTest, expected: &[(&str, &str)]) {
    let broken = conformance::run(&under_test);

    let mut expected_failures: Vec<&str> = expected.iter().map(|(case, _)| *case).collect();
    expected_failures.sort_unstable();
    assert_eq!(
        broken.failed_case_names(),
        expected_failures,
        "the divergent provider must fail exactly the cases covering the semantic it broke\n{}",
        broken.render()
    );
    // Divergent wrappers inherit FakeVfs's capabilities, so the fast-copy
    // cases skip by flag rather than failing — same named skip set as FakeVfs.
    let mut actual_skips: Vec<&str> = broken.skips().iter().map(|outcome| outcome.case).collect();
    actual_skips.sort_unstable();
    let mut expected_skips = FAKE_VFS_FAST_COPY_SKIPS.to_vec();
    expected_skips.sort_unstable();
    assert_eq!(
        actual_skips,
        expected_skips,
        "divergent FakeVfs wrappers may only skip the fast-copy cases\n{}",
        broken.render()
    );
    for (case, must_mention) in expected {
        assert_case_failed_mentioning(&broken, case, must_mention);
    }

    // The other half of "for that provider only": the same suite, same run,
    // against the conformant provider.
    assert_fake_vfs_conformant(&conformance::run(&fake_vfs()));
}

#[test]
fn the_suite_catches_a_mkdir_that_succeeds_onto_an_existing_path() {
    assert_discriminates(
        ProviderUnderTest::new("MkdirOntoExistingSucceeds", Expectations::default(), || {
            ProviderInstance::new(Box::new(MkdirOntoExistingSucceeds(FakeVfs::empty())))
        }),
        &[
            (
                "mkdir_onto_an_existing_directory_is_refused",
                "mkdir onto an existing directory: expected AlreadyExists",
            ),
            (
                "mkdir_onto_an_existing_file_is_refused_and_leaves_it_intact",
                "mkdir onto an existing file: expected AlreadyExists",
            ),
        ],
    );
}

#[test]
fn the_suite_catches_a_rename_that_silently_replaces_its_destination() {
    assert_discriminates(
        ProviderUnderTest::new("RenameClobbersDestination", Expectations::default(), || {
            ProviderInstance::new(Box::new(RenameClobbersDestination(FakeVfs::empty())))
        }),
        &[(
            "rename_over_an_existing_destination_matches_the_declaration",
            "rename over an existing destination: expected AlreadyExists",
        )],
    );
}

/// The same wrapper, declaring what it actually does. Its behaviour now
/// matches its declaration — and it still fails, because the contract settles
/// rename-over-existing rather than leaving it to a declaration. A provider
/// cannot declare its way out of the contract, only into a differently-named
/// failure.
#[test]
fn the_suite_catches_a_provider_that_declares_the_platform_default() {
    assert_discriminates(
        ProviderUnderTest::new(
            "RenameClobbersDestination (declaring ReplaceSilently)",
            Expectations {
                rename_over_existing: RenameOverExisting::ReplaceSilently,
                ..Expectations::default()
            },
            || ProviderInstance::new(Box::new(RenameClobbersDestination(FakeVfs::empty()))),
        ),
        &[(
            "rename_over_existing_declaration_matches_the_settled_contract",
            "settles rename-over-existing as a refusal",
        )],
    );
}

#[test]
fn the_suite_catches_a_write_that_publishes_before_it_finishes() {
    assert_discriminates(
        ProviderUnderTest::new(
            "WritePublishesBeforeFinish",
            Expectations::default(),
            || ProviderInstance::new(Box::new(WritePublishesBeforeFinish(FakeVfs::empty()))),
        ),
        &[
            // This one cannot reach its own assertions against a provider that
            // publishes at open: the destination's name is already taken, so
            // the collision the case exists to create cannot be set up. The
            // collision itself is covered by `PublishReplacesADirectory`.
            (
                "a_publish_over_a_path_that_became_a_directory_is_refused",
                "mkdir(/contested) must succeed, got AlreadyExists",
            ),
            (
                "an_abandoned_overwrite_leaves_the_original_content_intact",
                "the original content after an abandoned overwrite: got 0 bytes, expected 3000",
            ),
            (
                "an_abandoned_write_leaves_no_entry_and_no_enumerable_temporary",
                "metadata of an abandoned destination: expected NotFound",
            ),
            (
                "an_in_flight_destination_is_invisible_to_every_operation",
                "metadata of an in-flight destination: expected NotFound",
            ),
            // Publishing at open makes both in-flight writes visible at once,
            // so the discarded one is still there when the case looks. That
            // this case catches a defect about *publication timing* is not a
            // coincidence: "discarding one write leaves the other publishable"
            // is only meaningful if publication happens when it should.
            (
                "discarding_one_tag_leaves_another_tags_write_publishable",
                "only the write that was left alone may appear",
            ),
            // The empty file published at open occupies the name, so a
            // no-replace write can never publish to a "free" destination.
            (
                "a_no_replace_write_to_a_free_destination_publishes_normally",
                "finishing a no-replace write to a free destination must succeed, \
                 got AlreadyExists",
            ),
            // The replacement is visible (empty) the moment it is opened, so
            // the original is gone before the replacing write completes.
            (
                "a_default_write_over_an_existing_file_replaces_it_atomically",
                "the original while its replacement is in flight: got 0 bytes, expected 250",
            ),
        ],
    );
}

#[test]
fn the_suite_catches_a_non_recursive_delete_that_removes_a_populated_directory() {
    assert_discriminates(
        ProviderUnderTest::new(
            "SingleDeleteRemovesPopulatedDirectory",
            Expectations::default(),
            || {
                ProviderInstance::new(Box::new(SingleDeleteRemovesPopulatedDirectory(
                    FakeVfs::empty(),
                )))
            },
        ),
        &[(
            "single_delete_refuses_a_populated_directory",
            "single delete of a populated directory: expected DirectoryNotEmpty",
        )],
    );
}

/// The same medium, declared wrongly. Nothing about the provider changed —
/// only what it claims — and the suite must still fail it, or an expectations
/// descriptor would be a way to opt out of a case rather than a way to assert
/// a different outcome.
#[test]
fn the_suite_catches_a_case_insensitive_provider_that_declares_sensitivity() {
    assert_discriminates(
        ProviderUnderTest::new(
            "CaseFolding (declaring Sensitive)",
            Expectations::default(),
            || ProviderInstance::new(Box::new(CaseFolding(FakeVfs::empty()))),
        ),
        &[(
            "names_differing_only_in_case_match_the_declaration",
            "must keep both spellings as distinct entries",
        )],
    );
}

/// The refusal is right, and it happened too late.
///
/// Mutation-testing finding: reducing the suite's medium fingerprint to a
/// constant — which makes "performs no partial work" assert nothing at all —
/// survived every other test here. Not routed through
/// [`assert_discriminates`] because this provider legitimately skips most
/// cases: it declares almost nothing, and the skips are the point.
#[test]
fn the_suite_catches_a_refusal_that_did_its_damage_first() {
    let under_test = ProviderUnderTest::new(
        "RefusesWriteAfterCreatingIt",
        Expectations::default(),
        || ProviderInstance::new(Box::new(RefusesWriteAfterCreatingIt(FakeVfs::empty()))),
    );
    let report = conformance::run(&under_test);

    assert_eq!(
        report.failed_case_names(),
        vec!["capability_flags_are_obligations"],
        "a refusal that changed the medium must fail the capability case\n{}",
        report.render()
    );
    assert_case_failed_mentioning(
        &report,
        "capability_flags_are_obligations",
        "the refused write() changed the medium",
    );

    assert_fake_vfs_conformant(&conformance::run(&fake_vfs()));
}

/// The same rule, broken where only a **content digest** can see it.
///
/// Mutation-testing finding: replacing `content_digest` with a constant left
/// every test green, because the only provider exercising the fingerprint was
/// caught by a new entry line — which needs no digest, no size and no
/// recursion. This one adds nothing, removes nothing and changes no length: it
/// rewrites a file with different bytes, one directory below the root, and
/// then refuses.
#[test]
fn the_suite_catches_a_refusal_that_corrupted_a_file_it_left_the_right_size() {
    assert_discriminates(
        ProviderUnderTest::new(
            "CorruptsWhatItRefusesToWatch",
            Expectations::default(),
            || ProviderInstance::new(Box::new(CorruptsWhatItRefusesToWatch(FakeVfs::empty()))),
        ),
        &[(
            "capability_flags_are_obligations",
            "the refused watch() changed the medium",
        )],
    );
}

/// ...and the other half of the same finding: the `size` on each entry line.
///
/// For a file nobody can read, every digest is the same `<unreadable: …>`
/// string, so the only surviving witness to a truncation is the size the
/// fingerprint records. Dropping that field — or the recursion that reaches
/// this file — makes the refusal below invisible.
#[test]
fn the_suite_catches_a_refusal_that_truncated_a_file_it_cannot_read_back() {
    assert_discriminates(
        ProviderUnderTest::new(
            "TruncatesWhatItRefusesToWatch",
            Expectations::default(),
            || ProviderInstance::new(Box::new(TruncatesWhatItRefusesToWatch(FakeVfs::empty()))),
        ),
        &[(
            "capability_flags_are_obligations",
            "the refused watch() changed the medium",
        )],
    );
}

/// A refusal that changed nothing, and named the wrong operation.
///
/// Mutation-testing finding: deleting the suite's check that an `Unsupported`
/// names the operation it refused left every test green — no registered
/// provider had ever answered with someone else's `op`.
#[test]
fn the_suite_catches_a_refusal_that_names_the_wrong_operation() {
    assert_discriminates(
        ProviderUnderTest::new(
            "MisnamesTheOperationItRefuses",
            Expectations::default(),
            || ProviderInstance::new(Box::new(MisnamesTheOperationItRefuses(FakeVfs::empty()))),
        ),
        &[(
            "capability_flags_are_obligations",
            "a refusal must name the operation it refused",
        )],
    );
}

/// A guarantee about `write`, declared by a provider that has no `write`.
///
/// The check exists because `atomic_publish` qualifies how `write` publishes
/// and means nothing on its own; until now nothing had ever declared the pair,
/// so deleting the check changed no test's outcome. Not routed through
/// [`assert_discriminates`]: with `write` false, every case that needs it
/// skips, and those skips are the honest report.
#[test]
fn the_suite_catches_an_atomic_publish_claim_over_a_write_that_does_not_exist() {
    let under_test = ProviderUnderTest::new(
        "ClaimsAtomicPublishWithoutWrite",
        Expectations::default(),
        || ProviderInstance::new(Box::new(ClaimsAtomicPublishWithoutWrite)),
    );
    let report = conformance::run(&under_test);

    assert_eq!(
        report.failed_case_names(),
        vec!["capability_flags_are_obligations"],
        "a capability set that contradicts itself must fail the capability case\n{}",
        report.render()
    );
    assert_case_failed_mentioning(
        &report,
        "capability_flags_are_obligations",
        "there is no write for it to qualify",
    );

    assert_fake_vfs_conformant(&conformance::run(&fake_vfs()));
}

/// The collision the atomic-publish contract ends on: the destination's name
/// was taken by a directory while the write was in flight.
///
/// Its own wrapper because [`WritePublishesBeforeFinish`] can never reach
/// those assertions — it has already taken the name, so the case fails while
/// building the collision rather than while testing it.
#[test]
fn the_suite_catches_a_publish_that_replaces_a_directory() {
    assert_discriminates(
        ProviderUnderTest::new("PublishReplacesADirectory", Expectations::default(), || {
            ProviderInstance::new(Box::new(PublishReplacesADirectory(Arc::new(
                FakeVfs::empty(),
            ))))
        }),
        &[(
            "a_publish_over_a_path_that_became_a_directory_is_refused",
            "publishing over a path that became a directory must fail rather than replace it",
        )],
    );
}

/// Content, which is the thing all of this is protecting.
///
/// Mutation-testing finding: making the suite's `ensure_bytes_eq` return `Ok`
/// unconditionally survived every other test here — the byte comparisons were
/// catching real defects but nothing proved they still would.
#[test]
fn the_suite_catches_a_write_that_silently_drops_bytes() {
    assert_discriminates(
        ProviderUnderTest::new("TruncatesLargeWrites", Expectations::default(), || {
            ProviderInstance::new(Box::new(TruncatesLargeWrites(FakeVfs::empty())))
        }),
        &[
            (
                "a_large_write_is_accepted_across_many_chunks",
                "a 100 KB write read back: got 4096 bytes, expected 100000",
            ),
            (
                "a_tagged_write_publishes_exactly_what_an_untagged_one_would",
                "a tagged write's content: got 4096 bytes, expected 9000",
            ),
            (
                "completing_a_write_publishes_the_whole_content",
                "the published content: got 4096 bytes, expected 5000",
            ),
        ],
    );
}

/// The refusal is right, the error is wrong.
///
/// Mutation-testing finding: relaxing the suite's `expect_err` to accept any
/// error rather than the variant the trait names survived every other test
/// here. It is the failure mode group 6 will meet first — a real filesystem
/// hands back `ENOTDIR`/`ENOTEMPTY` and the provider has to map them — so the
/// suite has to be shown to insist on the mapping.
#[test]
fn the_suite_catches_a_refusal_that_returns_the_wrong_typed_error() {
    assert_discriminates(
        ProviderUnderTest::new("MistypesItsErrors", Expectations::default(), || {
            ProviderInstance::new(Box::new(MistypesItsErrors(FakeVfs::empty())))
        }),
        &[(
            "single_delete_refuses_a_populated_directory",
            "expected DirectoryNotEmpty, got Io",
        )],
    );
}

/// A provider that declares names reserved and then creates them anyway.
///
/// Plain `FakeVfs` — nothing wrapped — registered with [`Picky`]'s
/// declaration but not its behaviour. Without this, `reserved_names` would be a
/// field a provider could set to make a case *easier*; with it, setting the
/// field is a promise the suite collects on.
#[test]
fn the_suite_catches_a_provider_that_declares_reserved_names_it_does_not_refuse() {
    assert_discriminates(
        ProviderUnderTest::new(
            "FakeVfs (declaring reserved names it honours nothing of)",
            Expectations {
                reserved_names: Picky::RESERVED.iter().map(|n| VfsName::from(*n)).collect(),
                ..Expectations::default()
            },
            || ProviderInstance::new(Box::new(FakeVfs::empty())),
        ),
        &[(
            "reserved_names_are_refused_and_others_are_creatable",
            "is declared reserved, so creating it must be refused",
        )],
    );
}

/// The same, for the declared path-length limit — and the only thing that
/// currently runs the `Some(limit)` branch's *failing* half.
#[test]
fn the_suite_catches_a_provider_that_declares_a_path_limit_it_does_not_enforce() {
    assert_discriminates(
        ProviderUnderTest::new(
            "FakeVfs (declaring a path limit it does not enforce)",
            Expectations {
                max_path_len: Some(Picky::MAX_PATH_LEN),
                ..Expectations::default()
            },
            || ProviderInstance::new(Box::new(FakeVfs::empty())),
        ),
        &[(
            "a_long_path_behaves_as_declared",
            "exceeds the declared limit",
        )],
    );
}

/// A limit so small the case cannot build an under/over pair around it.
///
/// It used to report a skip nobody had ever taken. A skip is the wrong answer:
/// nothing on any platform refuses `/aaaaaaaaaaaaaaa`, so a declaration this
/// small describes a mistake in the registration rather than a medium the
/// suite has to accommodate — and every caller of `assert_conformant` would
/// have been failed by the skip anyway, with a worse message.
#[test]
fn the_suite_refuses_a_declared_path_limit_too_small_to_test() {
    assert_discriminates(
        ProviderUnderTest::new(
            "FakeVfs (declaring an unusable path limit)",
            Expectations {
                max_path_len: Some(4),
                ..Expectations::default()
            },
            || ProviderInstance::new(Box::new(FakeVfs::empty())),
        ),
        &[(
            "a_long_path_behaves_as_declared",
            "declare None if the provider has no limit worth modelling",
        )],
    );
}

/// A provider whose files are the right length and the wrong bytes.
///
/// Every case in the set below fails on a `payload` comparison and on nothing
/// else — no size, no listing, no metadata assertion can see this defect. That
/// makes the set the pin on the `payload` helper's pattern: flatten it to
/// zeroes and this provider satisfies all nine, shrinking the set and failing
/// this test.
#[test]
fn the_suite_catches_a_write_that_stores_the_right_length_and_the_wrong_bytes() {
    assert_discriminates(
        ProviderUnderTest::new(
            "FabricatesContentPastItsBuffer",
            Expectations::default(),
            || ProviderInstance::new(Box::new(FabricatesContentPastItsBuffer(FakeVfs::empty()))),
        ),
        &[
            (
                "a_large_write_is_accepted_across_many_chunks",
                "a 100 KB write read back: got 100000 bytes, expected 100000, \
                 first differing byte at offset 256",
            ),
            (
                "a_tagged_write_publishes_exactly_what_an_untagged_one_would",
                "a tagged write's content: got 9000 bytes, expected 9000, \
                 first differing byte at offset 256",
            ),
            (
                "stashing_and_restoring_a_destination_is_private_and_byte_exact",
                "restored destination: got 257 bytes, expected 257, \
                 first differing byte at offset 256",
            ),
            (
                "an_abandoned_overwrite_leaves_the_original_content_intact",
                "the original content after an abandoned overwrite: got 3000 bytes, \
                 expected 3000, first differing byte at offset 256",
            ),
            (
                "discarding_never_touches_a_published_destination",
                "a published destination after discarding its tag: got 512 bytes, \
                 expected 512, first differing byte at offset 256",
            ),
            (
                "discarding_one_tag_leaves_another_tags_write_publishable",
                "the surviving write's content: got 2048 bytes, expected 2048, \
                 first differing byte at offset 256",
            ),
            (
                "a_long_path_behaves_as_declared",
                "the content at a long path: got 512 bytes, expected 512, \
                 first differing byte at offset 256",
            ),
            (
                "completing_a_write_publishes_the_whole_content",
                "the published content: got 5000 bytes, expected 5000, \
                 first differing byte at offset 256",
            ),
            (
                "rename_moves_a_file_with_its_content",
                "the moved content: got 1024 bytes, expected 1024, \
                 first differing byte at offset 256",
            ),
            (
                "renaming_a_path_onto_itself_is_a_no_op",
                "the untouched content: got 512 bytes, expected 512, \
                 first differing byte at offset 256",
            ),
        ],
    );
}
