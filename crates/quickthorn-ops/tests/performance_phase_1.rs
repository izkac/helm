//! Deterministic work-count and correctness regressions for Performance Phase 1.

#![allow(clippy::expect_used, clippy::panic)]
// Some helpers serve only the tests that macOS leaves out.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_ops::{
    scan_until, ConflictPolicy, Engine, EngineUndoStatus, JobRequest, JobSpec, JobState, Journal,
    ProviderIdentity,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, DeleteMode, FastCopyOptions, FastCopyProgress, FastCopyReport,
    GuardedDeleteOutcome, ListOptions, ListingStream, LocalProvider, Metadata, MountTable,
    MountedProvider, MutationProof, ProviderKind, ReadHandle, RenameOptions, StagingTag,
    UndoBackupTag, VPath, VfsError, VfsProvider, WriteHandle, WriteOptions,
};

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid vpath")
}

struct CountingProvider {
    inner: Arc<dyn VfsProvider + Send + Sync>,
    identity_calls: AtomicUsize,
    capabilities_at_calls: AtomicUsize,
    fast_copy_calls: AtomicUsize,
    list_calls: AtomicUsize,
    cross_device_rename: bool,
    bump_revision_every_fast_copy: Option<usize>,
    revision: std::sync::atomic::AtomicU64,
}

impl CountingProvider {
    fn new(inner: Arc<dyn VfsProvider + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            identity_calls: AtomicUsize::new(0),
            capabilities_at_calls: AtomicUsize::new(0),
            fast_copy_calls: AtomicUsize::new(0),
            list_calls: AtomicUsize::new(0),
            cross_device_rename: false,
            bump_revision_every_fast_copy: None,
            revision: std::sync::atomic::AtomicU64::new(0),
        })
    }

    fn with_cross_device_rename(inner: Arc<dyn VfsProvider + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            identity_calls: AtomicUsize::new(0),
            capabilities_at_calls: AtomicUsize::new(0),
            fast_copy_calls: AtomicUsize::new(0),
            list_calls: AtomicUsize::new(0),
            cross_device_rename: true,
            bump_revision_every_fast_copy: None,
            revision: std::sync::atomic::AtomicU64::new(0),
        })
    }

    fn with_revision_bump_every(
        inner: Arc<dyn VfsProvider + Send + Sync>,
        every: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            identity_calls: AtomicUsize::new(0),
            capabilities_at_calls: AtomicUsize::new(0),
            fast_copy_calls: AtomicUsize::new(0),
            list_calls: AtomicUsize::new(0),
            cross_device_rename: false,
            bump_revision_every_fast_copy: Some(every),
            revision: std::sync::atomic::AtomicU64::new(0),
        })
    }
}

impl VfsProvider for CountingProvider {
    fn stable_undo_identity(&self) -> Option<String> {
        self.identity_calls.fetch_add(1, Ordering::Relaxed);
        self.inner.stable_undo_identity()
    }

    fn routing_revision(&self) -> u64 {
        self.inner
            .routing_revision()
            .wrapping_add(self.revision.load(Ordering::Relaxed))
    }

    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn parallel_items(&self) -> usize {
        self.inner.parallel_items()
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn capabilities_at(&self, path: &VPath) -> quickthorn_vfs::Result<Capabilities> {
        self.capabilities_at_calls.fetch_add(1, Ordering::Relaxed);
        self.inner.capabilities_at(path)
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.list_calls.fetch_add(1, Ordering::Relaxed);
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.inner.read(path)
    }

    fn write(&self, path: &VPath, opts: WriteOptions) -> quickthorn_vfs::Result<WriteHandle> {
        self.inner.write(path, opts)
    }

    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(path, mode)
    }

    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> quickthorn_vfs::Result<()> {
        if self.cross_device_rename {
            return Err(VfsError::CrossDevice {
                from: from.display(),
                to: to.display(),
            });
        }
        self.inner.rename(from, to, opts)
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> quickthorn_vfs::Result<()> {
        self.inner.discard_incomplete(dest, tag)
    }

    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: FastCopyOptions,
        on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<FastCopyReport> {
        let count = self.fast_copy_calls.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(every) = self.bump_revision_every_fast_copy {
            if every > 0 && count.is_multiple_of(every) {
                self.revision.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.inner.fast_copy(source, dest, opts, on_segment)
    }

    fn capture_mutation_proof(&self, path: &VPath) -> quickthorn_vfs::Result<MutationProof> {
        self.inner.capture_mutation_proof(path)
    }

    fn mutation_proof_matches(
        &self,
        path: &VPath,
        proof: &MutationProof,
    ) -> quickthorn_vfs::Result<bool> {
        self.inner.mutation_proof_matches(path, proof)
    }

    fn delete_if_proof_matches(
        &self,
        path: &VPath,
        mode: DeleteMode,
        proof: &MutationProof,
        tag: &UndoBackupTag,
    ) -> quickthorn_vfs::Result<GuardedDeleteOutcome> {
        self.inner.delete_if_proof_matches(path, mode, proof, tag)
    }
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn durable_copy_caches_identity_and_capabilities_and_uses_proof_fast_copy() {
    let root = tempfile::tempdir().expect("local root");
    let src_dir = root.path().join("src");
    let dst_dir = root.path().join("dst");
    std::fs::create_dir(&src_dir).expect("src");
    std::fs::create_dir(&dst_dir).expect("dst");

    let count = 32usize;
    let mut sources = Vec::with_capacity(count);
    for i in 0..count {
        let name = format!("f{i:03}.txt");
        std::fs::write(src_dir.join(&name), format!("payload-{i:03}")).expect("write");
        sources.push(vp(&format!("/src/{name}")));
    }

    let mut table = MountTable::new();
    table.mount(
        vp("/"),
        Arc::new(LocalProvider::new(root.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let identity = ProviderIdentity::new(
        mounted
            .stable_undo_identity()
            .expect("local mount has stable identity"),
    );
    let counting = CountingProvider::new(mounted.as_provider());

    let queue = tempfile::tempdir().expect("queue dir");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&counting) as Arc<_>,
        identity,
        Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");

    // Reset counts after engine open so we strictly measure job execution work.
    counting.identity_calls.store(0, Ordering::Relaxed);
    counting.capabilities_at_calls.store(0, Ordering::Relaxed);
    counting.fast_copy_calls.store(0, Ordering::Relaxed);

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources,
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    // O(1) provider identity probes per job (not 2*N per file).
    let id_calls = counting.identity_calls.load(Ordering::Relaxed);
    assert!(
        id_calls <= 2,
        "expected O(1) provider identity probes for {count} files, got {id_calls}"
    );

    // O(1) capabilities_at probes per parent folder (not 2*N per file).
    let cap_calls = counting.capabilities_at_calls.load(Ordering::Relaxed);
    assert!(
        cap_calls <= 8,
        "expected cached per-parent capabilities_at probes for {count} files, got {cap_calls}"
    );

    // Small durable-Undo copies take the proof-producing fast path.
    assert_eq!(
        counting.fast_copy_calls.load(Ordering::Relaxed),
        count,
        "every small file must use fast_copy with inline proof"
    );

    // Undo still works end-to-end using the proofs derived on the fast path.
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));
    let undo_job = engine.submit_undo().expect("submit undo");
    assert_eq!(engine.wait(undo_job), Some(JobState::Completed));
    for i in 0..count {
        assert!(!dst_dir.join(format!("f{i:03}.txt")).exists());
        assert!(src_dir.join(format!("f{i:03}.txt")).exists());
    }
}

#[test]
fn scan_delete_observes_stop_predicate() {
    let vfs = FakeVfs::builder()
        .dir("/root")
        .dir("/root/a")
        .file("/root/a/1.txt", 1)
        .dir("/root/b")
        .file("/root/b/2.txt", 1)
        .dir("/root/c")
        .file("/root/c/3.txt", 1)
        .dir("/root/d")
        .file("/root/d/4.txt", 1)
        .build();
    let counting = CountingProvider::new(Arc::new(vfs));
    let checks = AtomicUsize::new(0);
    let plan = scan_until(
        counting.as_ref(),
        &JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/root")],
                recursive: true,
            },
            ConflictPolicy::Fail,
        ),
        &|| checks.fetch_add(1, Ordering::Relaxed) >= 2,
    )
    .expect("scan_until");

    assert!(
        counting.list_calls.load(Ordering::Relaxed) <= 2,
        "scan_delete should stop promptly once stop() turns true, listed {} dirs",
        counting.list_calls.load(Ordering::Relaxed)
    );
    assert!(
        plan.items().len() < 9,
        "stopped scan should not have materialized all 9 tree items"
    );
}

#[test]
fn cross_device_move_expands_source_tree_in_one_pass() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .dir("/src/sub1")
        .file("/src/sub1/a.txt", 5)
        .dir("/src/sub2")
        .file("/src/sub2/b.txt", 4)
        .dir("/dst")
        .build();
    let counting = CountingProvider::with_cross_device_rename(Arc::new(vfs));
    let engine = Engine::new(Arc::clone(&counting) as Arc<_>, |_| {});

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit move");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    // Source has 3 directories (/src, /src/sub1, /src/sub2). Single-pass
    // expand_move lists each source directory once (plus 1-2 destination/root
    // probes in KnownEntries), rather than walking the whole tree twice.
    let lists = counting.list_calls.load(Ordering::Relaxed);
    assert!(
        lists <= 5,
        "expected single-pass move expansion (<=5 list calls), got {lists}"
    );
    assert!(counting.metadata(&vp("/dst/src/sub1/a.txt")).is_ok());
    assert!(counting.metadata(&vp("/dst/src/sub2/b.txt")).is_ok());
    assert!(counting.metadata(&vp("/src")).is_err());
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn routing_revision_bump_invalidates_cached_identity_mid_job() {
    let root = tempfile::tempdir().expect("local root");
    let src_dir = root.path().join("src");
    let dst_dir = root.path().join("dst");
    std::fs::create_dir(&src_dir).expect("src");
    std::fs::create_dir(&dst_dir).expect("dst");

    // Put files in separate subdirectories and copy the tree so each subdir
    // yields its own batch across which the bumped routing revision is observed.
    for d in 0..8usize {
        let sub = src_dir.join(format!("d{d}"));
        std::fs::create_dir(&sub).expect("sub");
        for f in 0..2usize {
            let name = format!("f{f}.txt");
            std::fs::write(sub.join(&name), format!("data-{d}-{f}")).expect("write");
        }
    }

    let mut table = MountTable::new();
    table.mount(
        vp("/"),
        Arc::new(LocalProvider::new(root.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let identity = ProviderIdentity::new(
        mounted
            .stable_undo_identity()
            .expect("local mount has stable identity"),
    );
    // Bump routing_revision on every 2nd fast_copy so cached identity must refresh.
    let counting = CountingProvider::with_revision_bump_every(mounted.as_provider(), 2);

    let queue = tempfile::tempdir().expect("queue dir");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&counting) as Arc<_>,
        identity,
        Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");

    counting.identity_calls.store(0, Ordering::Relaxed);

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    // With 16 copies bumping routing_revision every 2 files, cached identity
    // must be re-validated more than once (proving revision invalidation works).
    let id_calls = counting.identity_calls.load(Ordering::Relaxed);
    assert!(
        id_calls >= 3,
        "expected routing_revision bumps to invalidate cached identity, got only {id_calls} calls"
    );
}
