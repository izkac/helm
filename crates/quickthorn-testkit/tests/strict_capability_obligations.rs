//! M1: the shared capability case must enforce each strict-operation flag.

use quickthorn_testkit::conformance::{
    self, CaseStatus, Expectations, ProviderInstance, ProviderUnderTest,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, DeleteMode, ListOptions, ListingStream, Metadata, ReadHandle, RenameOptions,
    VPath, VfsError, VfsProvider, WriteHandle, WriteOptions,
};

#[derive(Clone, Copy)]
enum StrictOperation {
    Metadata,
    Read,
}

impl StrictOperation {
    fn name(self) -> &'static str {
        match self {
            Self::Metadata => "metadata_no_follow",
            Self::Read => "read_bounded_no_follow",
        }
    }
}

struct StrictLiar {
    inner: FakeVfs,
    operation: StrictOperation,
    advertised: bool,
}

impl VfsProvider for StrictLiar {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            read: true,
            write: true,
            mkdir: true,
            delete: true,
            rename: true,
            atomic_publish: true,
            metadata_no_follow: self.advertised
                && matches!(self.operation, StrictOperation::Metadata),
            read_bounded_no_follow: self.advertised
                && matches!(self.operation, StrictOperation::Read),
            ..Capabilities::default()
        }
    }

    fn list(&self, path: &VPath, options: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, options)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.inner.read(path)
    }

    fn write(&self, path: &VPath, options: WriteOptions) -> quickthorn_vfs::Result<WriteHandle> {
        self.inner.write(path, options)
    }

    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(path, mode)
    }

    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        options: RenameOptions,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.rename(from, to, options)
    }

    fn metadata_no_follow(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        if !self.advertised && matches!(self.operation, StrictOperation::Metadata) {
            self.inner.metadata_no_follow(path)
        } else {
            Err(VfsError::Unsupported {
                op: "metadata_no_follow",
            })
        }
    }

    fn read_bounded_no_follow(
        &self,
        path: &VPath,
        limit: usize,
    ) -> quickthorn_vfs::Result<Vec<u8>> {
        if !self.advertised && matches!(self.operation, StrictOperation::Read) {
            self.inner.read_bounded_no_follow(path, limit)
        } else {
            Err(VfsError::Unsupported {
                op: "read_bounded_no_follow",
            })
        }
    }
}

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "integration-test assertion helper"
)]
fn assert_strict_lie_is_rejected(operation: StrictOperation, advertised: bool) {
    let under_test = ProviderUnderTest::new(
        "strict capability liar",
        Expectations::default(),
        move || {
            ProviderInstance::new(Box::new(StrictLiar {
                inner: FakeVfs::empty(),
                operation,
                advertised,
            }))
        },
    );
    let report = conformance::run(&under_test);
    let outcome = report
        .outcomes
        .iter()
        .find(|outcome| outcome.case == "capability_flags_are_obligations")
        .expect("existing shared capability case must run");
    let CaseStatus::Failed { detail } = &outcome.status else {
        panic!(
            "shared capability case accepted {} advertised={advertised}: {:?}",
            operation.name(),
            outcome.status
        );
    };
    assert!(
        detail.contains(operation.name()),
        "must name the sole dishonest operation: {detail}"
    );
    assert!(
        detail.contains("Unsupported"),
        "must explain the typed capability obligation: {detail}"
    );
    assert_eq!(
        report.failed_case_names(),
        vec!["capability_flags_are_obligations"],
        "the wrapper's ordinary operations must remain conformant",
    );
}

#[test]
fn conformance_rejects_advertised_strict_metadata_that_returns_unsupported() {
    assert_strict_lie_is_rejected(StrictOperation::Metadata, true);
}

#[test]
fn conformance_rejects_advertised_bounded_read_that_returns_unsupported() {
    assert_strict_lie_is_rejected(StrictOperation::Read, true);
}

#[test]
fn conformance_rejects_unadvertised_strict_metadata_that_succeeds() {
    assert_strict_lie_is_rejected(StrictOperation::Metadata, false);
}

#[test]
fn conformance_rejects_unadvertised_bounded_read_that_succeeds() {
    assert_strict_lie_is_rejected(StrictOperation::Read, false);
}
