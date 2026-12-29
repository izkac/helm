//! The no-replace conformance cases discriminate.
//!
//! `tests/conformance.rs` proves the rest of the suite fails a provider that
//! breaks one semantic; this file does the same for "a caller can forbid
//! publication from replacing an entry". Two wrappers over `FakeVfs` ignore
//! the request — one on the streaming write, one on fast copy — and each must
//! fail exactly the case covering it. A third wrapper honours it on a fast
//! copy, which is the only way the fast-copy branch of the fast-copy case runs
//! inside this crate at all: `FakeVfs` itself does not advertise fast copy.

use quickthorn_testkit::conformance::{
    self, CaseStatus, ConformanceReport, Expectations, ProviderInstance, ProviderUnderTest,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, DeleteMode, FastCopyMechanism, FastCopyOptions, FastCopyProgress, FastCopyReport,
    GuardedDeleteOutcome, ListOptions, ListingStream, Metadata, MutationProof, ReadHandle,
    RenameOptions, Result as VfsResult, SetAttributesRequest, StagingTag, UndoBackupTag, VPath,
    VfsError, VfsProvider, WatchStream, WriteHandle, WriteOptions,
};

/// The cases FakeVfs skips because it does not advertise fast copy.
const FAST_COPY_ONLY_CASES: &[&str] = &[
    "fast_copy_round_trip_is_byte_exact",
    "cancelled_fast_copy_leaves_no_destination_or_enumerable_temporary",
];

/// Forward every operation the suite exercises to `self.inner`, except
/// `write`, `fast_copy` and `capabilities`, which each wrapper spells out.
macro_rules! forward_all_but_write_and_fast_copy {
    () => {
        fn capabilities_at(&self, path: &VPath) -> VfsResult<Capabilities> {
            self.inner
                .capabilities_at(path)
                .map(|_| self.capabilities())
        }
        fn list(&self, path: &VPath, opts: ListOptions) -> VfsResult<ListingStream> {
            self.inner.list(path, opts)
        }
        fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
            self.inner.metadata(path)
        }
        fn read(&self, path: &VPath) -> VfsResult<ReadHandle> {
            self.inner.read(path)
        }
        fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> VfsResult<()> {
            self.inner.discard_incomplete(dest, tag)
        }
        fn mkdir(&self, path: &VPath) -> VfsResult<()> {
            self.inner.mkdir(path)
        }
        fn delete(&self, path: &VPath, mode: DeleteMode) -> VfsResult<()> {
            self.inner.delete(path, mode)
        }
        fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> VfsResult<()> {
            self.inner.rename(from, to, opts)
        }
        fn watch(&self, path: &VPath) -> VfsResult<WatchStream> {
            self.inner.watch(path)
        }
        fn capture_mutation_proof(&self, path: &VPath) -> VfsResult<MutationProof> {
            self.inner.capture_mutation_proof(path)
        }
        fn mutation_proof_matches(&self, path: &VPath, proof: &MutationProof) -> VfsResult<bool> {
            self.inner.mutation_proof_matches(path, proof)
        }
        fn delete_if_proof_matches(
            &self,
            path: &VPath,
            mode: DeleteMode,
            proof: &MutationProof,
            tag: &UndoBackupTag,
        ) -> VfsResult<GuardedDeleteOutcome> {
            self.inner.delete_if_proof_matches(path, mode, proof, tag)
        }
        fn stash_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
            self.inner.stash_undo_backup(dest, tag)
        }
        fn restore_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
            self.inner.restore_undo_backup(dest, tag)
        }
        fn discard_undo_backup(&self, dest: &VPath, tag: &UndoBackupTag) -> VfsResult<()> {
            self.inner.discard_undo_backup(dest, tag)
        }
        fn set_attributes(&self, path: &VPath, req: &SetAttributesRequest) -> VfsResult<()> {
            self.inner.set_attributes(path, req)
        }
    };
}

/// A `FakeVfs` that advertises fast copy and implements it as a staged
/// streaming copy through its own `write` — honouring `no_replace` exactly as
/// the streaming path does, unless `ignore_no_replace` says otherwise.
struct FastCopyingFake {
    inner: FakeVfs,
    /// The break: fast copy drops the caller's no-replace request.
    ignore_no_replace_on_fast_copy: bool,
    /// The break: streaming write drops the caller's no-replace request.
    ignore_no_replace_on_write: bool,
    advertise_fast_copy: bool,
}

impl FastCopyingFake {
    fn new() -> Self {
        Self {
            inner: FakeVfs::empty(),
            ignore_no_replace_on_fast_copy: false,
            ignore_no_replace_on_write: false,
            advertise_fast_copy: true,
        }
    }
}

impl VfsProvider for FastCopyingFake {
    forward_all_but_write_and_fast_copy!();

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            fast_copy: self.advertise_fast_copy,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn write(&self, path: &VPath, opts: WriteOptions) -> VfsResult<WriteHandle> {
        let no_replace = opts.no_replace && !self.ignore_no_replace_on_write;
        self.inner.write(path, WriteOptions { no_replace, ..opts })
    }

    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: FastCopyOptions,
        on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
    ) -> VfsResult<FastCopyReport> {
        if !self.advertise_fast_copy {
            return Err(VfsError::Unsupported { op: "fast_copy" });
        }
        let bytes = self.inner.read(source)?.read_to_end()?;
        let mut handle = self.inner.write(
            dest,
            WriteOptions {
                staging_tag: opts.staging_tag,
                no_replace: opts.no_replace && !self.ignore_no_replace_on_fast_copy,
                ..WriteOptions::default()
            },
        )?;
        handle.write_all(&bytes)?;
        if !on_segment(FastCopyProgress {
            bytes_copied: bytes.len() as u64,
        }) {
            // Dropping the handle abandons its staging slot.
            drop(handle);
            return Err(VfsError::Other {
                message: "operation interrupted".to_owned(),
            });
        }
        handle.finish()?;
        Ok(FastCopyReport {
            bytes_copied: bytes.len() as u64,
            mechanism: FastCopyMechanism::Unspecified,
            proof: None,
        })
    }
}

fn under_test(name: &str, build: fn() -> FastCopyingFake) -> ConformanceReport {
    conformance::run(&ProviderUnderTest::new(
        name,
        Expectations::default(),
        move || ProviderInstance::new(Box::new(build())),
    ))
}

fn failure_detail<'a>(report: &'a ConformanceReport, case: &str) -> Option<&'a str> {
    report
        .outcomes
        .iter()
        .find(|outcome| outcome.case == case)
        .and_then(|outcome| match &outcome.status {
            CaseStatus::Failed { detail } => Some(detail.as_str()),
            _ => None,
        })
}

/// The honest fast-copying fake runs every case, the fast-copy ones included,
/// and fails none: the fast-copy branch of the no-replace case is satisfiable.
#[test]
fn a_fast_copy_that_honours_no_replace_passes_every_case() {
    let report = under_test("FastCopyingFake", FastCopyingFake::new);
    report.assert_conformant();
    assert!(
        report
            .passed_case_names()
            .contains(&"a_no_replace_fast_copy_never_replaces_an_occupant"),
        "the fast-copy no-replace case must run and pass\n{}",
        report.render()
    );
}

/// Without fast copy the same case asserts the fallback outcome and still
/// passes — it is not a skip.
#[test]
fn without_fast_copy_the_case_asserts_the_fallback_and_passes() {
    let report = under_test("FastCopyingFake (fast copy not advertised)", || {
        FastCopyingFake {
            advertise_fast_copy: false,
            ..FastCopyingFake::new()
        }
    });
    report.assert_conformant_with_skips(FAST_COPY_ONLY_CASES);
    assert!(report
        .passed_case_names()
        .contains(&"a_no_replace_fast_copy_never_replaces_an_occupant"));
}

#[test]
fn the_suite_catches_a_write_that_ignores_no_replace() {
    let report = under_test("WriteIgnoresNoReplace", || FastCopyingFake {
        ignore_no_replace_on_write: true,
        ..FastCopyingFake::new()
    });
    assert_eq!(
        report.failed_case_names(),
        vec!["a_no_replace_write_reports_an_occupant_created_mid_write"],
        "a write that replaces despite no_replace must fail exactly the no-replace write case\n{}",
        report.render()
    );
    let detail = failure_detail(
        &report,
        "a_no_replace_write_reports_an_occupant_created_mid_write",
    );
    assert!(
        detail.is_some_and(|detail| detail.contains(
            "finishing a no-replace write whose destination was taken mid-write: \
             expected AlreadyExists, got Ok(())"
        )),
        "the case must fail at the publish outcome, got {detail:?}"
    );
}

#[test]
fn the_suite_catches_a_fast_copy_that_ignores_no_replace() {
    let report = under_test("FastCopyIgnoresNoReplace", || FastCopyingFake {
        ignore_no_replace_on_fast_copy: true,
        ..FastCopyingFake::new()
    });
    assert_eq!(
        report.failed_case_names(),
        vec!["a_no_replace_fast_copy_never_replaces_an_occupant"],
        "a fast copy that replaces despite no_replace must fail exactly the fast-copy case\n{}",
        report.render()
    );
    let detail = failure_detail(&report, "a_no_replace_fast_copy_never_replaces_an_occupant");
    assert!(
        detail.is_some_and(|detail| detail.contains(
            "no-replace fast_copy onto an occupied destination: expected AlreadyExists, got Ok("
        )),
        "the case must fail at the occupied fast copy, got {detail:?}"
    );
}
