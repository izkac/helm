//! F75: copy path negotiation (fast vs generic vs silent fallback).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use quickthorn_ops::{
    execute, ConflictPolicy, Control, CopyPathKind, Engine, EngineUndoStatus, Executed,
    ItemContext, JobRequest, JobSpec, JobState, Journal, PlanItem, ProviderIdentity,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_testkit::{CopyPathTaken, FakeVfs, PathTakenLog};
use quickthorn_vfs::{LocalProvider, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid")
}

#[test]
fn fake_vfs_copy_takes_generic_path() {
    let vfs = FakeVfs::builder()
        .file_with_content("/a.bin", b"payload")
        .build();
    let trash = FakeTrash::default();
    let log = PathTakenLog::new();
    let kinds = Mutex::new(Vec::new());
    let sink = |k: CopyPathKind| {
        kinds.lock().expect("lock").push(k);
        let taken = match k {
            CopyPathKind::Fast => CopyPathTaken::Fast,
            CopyPathKind::Generic => CopyPathTaken::Generic,
            CopyPathKind::FallbackAfterFast => CopyPathTaken::FallbackAfterFast,
        };
        log.record("/a.bin", taken);
    };
    let ctx = ItemContext {
        provider: &vfs,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        overwrite_backup: None,
        on_copy_path: Some(&sink),
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };
    let item = PlanItem::copy_file(vp("/a.bin"), vp("/b.bin"), 7);
    match execute(&item, &ctx) {
        Executed::Done { bytes, .. } => assert_eq!(bytes, 7),
        other => panic!("expected Done, got {other:?}"),
    }
    assert_eq!(
        kinds.lock().expect("lock").as_slice(),
        &[CopyPathKind::Generic]
    );
    assert_eq!(
        log.snapshot(),
        vec![("/a.bin".to_owned(), CopyPathTaken::Generic)]
    );
}

#[test]
fn local_provider_copy_takes_fast_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.bin"), b"local-fast").expect("write");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    assert!(
        provider.capabilities().fast_copy,
        "LocalProvider must advertise fast_copy on this host"
    );
    let trash = FakeTrash::default();
    let kinds = Mutex::new(Vec::new());
    let sink = |k: CopyPathKind| kinds.lock().expect("lock").push(k);
    let ctx = ItemContext {
        provider: &provider,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        overwrite_backup: None,
        on_copy_path: Some(&sink),
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };
    let item = PlanItem::copy_file(vp("/a.bin"), vp("/b.bin"), 10);
    match execute(&item, &ctx) {
        Executed::Done { bytes, .. } => assert_eq!(bytes, 10),
        other => panic!("expected Done, got {other:?}"),
    }
    assert_eq!(
        kinds.lock().expect("lock").as_slice(),
        &[CopyPathKind::Fast]
    );
    assert_eq!(
        std::fs::read(dir.path().join("b.bin")).expect("read"),
        b"local-fast"
    );
}

struct ObservedFastProvider {
    inner: LocalProvider,
    proof_demands: Mutex<Vec<bool>>,
    strong_proof: bool,
}

impl VfsProvider for ObservedFastProvider {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        let mut capabilities = self.inner.capabilities();
        capabilities.metadata_no_follow = false;
        capabilities.read_bounded_no_follow = false;
        capabilities.strong_mutation_proof = self.strong_proof;
        if !self.strong_proof {
            capabilities.undo_backup = false;
        }
        capabilities
    }

    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(path)
    }
    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        self.inner.write(path, opts)
    }
    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(path, mode)
    }
    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.rename(from, to, opts)
    }
    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: quickthorn_vfs::FastCopyOptions,
        on_segment: &mut dyn FnMut(quickthorn_vfs::FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::FastCopyReport> {
        self.proof_demands
            .lock()
            .expect("proof demand lock")
            .push(opts.require_proof);
        self.inner.fast_copy(source, dest, opts, on_segment)
    }
}

#[test]
fn durable_copy_without_strong_proof_support_keeps_fast_path_and_arms_barrier() {
    let root = tempfile::tempdir().expect("local root");
    std::fs::write(root.path().join("source.bin"), b"fast but not undoable").expect("source");
    std::fs::create_dir(root.path().join("destination")).expect("destination");
    let provider = Arc::new(ObservedFastProvider {
        inner: LocalProvider::new(root.path().to_path_buf()),
        proof_demands: Mutex::new(Vec::new()),
        strong_proof: false,
    });
    let queue = tempfile::tempdir().expect("queue");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&provider) as Arc<_>,
        ProviderIdentity::new("weak-proof-fast"),
        Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/source.bin")],
                destination: vp("/destination"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("copy");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    assert_eq!(
        provider
            .proof_demands
            .lock()
            .expect("proof demands")
            .as_slice(),
        &[false],
        "a weak provider must not be forced off its normal fast path"
    );
    assert_eq!(
        std::fs::read(root.path().join("destination/source.bin")).expect("output"),
        b"fast but not undoable"
    );
    assert!(matches!(
        engine.undo_status(),
        EngineUndoStatus::Unavailable(_)
    ));
}

#[test]
fn large_durable_local_copy_asks_for_a_proof() {
    let root = tempfile::tempdir().expect("local root");
    let bytes = vec![0x5a; 64 * 1024 + 1];
    std::fs::write(root.path().join("source.bin"), &bytes).expect("source");
    std::fs::create_dir(root.path().join("destination")).expect("destination");
    let provider = Arc::new(ObservedFastProvider {
        inner: LocalProvider::new(root.path().to_path_buf()),
        proof_demands: Mutex::new(Vec::new()),
        strong_proof: true,
    });
    let queue = tempfile::tempdir().expect("queue");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&provider) as Arc<_>,
        ProviderIdentity::new("strong-proof-fast"),
        Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/source.bin")],
                destination: vp("/destination"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("copy");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    assert_eq!(
        provider
            .proof_demands
            .lock()
            .expect("proof demands")
            .as_slice(),
        &[true],
        "a large durable copy must be undoable like a small one"
    );
    assert_eq!(
        std::fs::read(root.path().join("destination/source.bin")).expect("output"),
        bytes
    );
    #[cfg(any(target_os = "linux", windows))]
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));
}

#[test]
fn force_generic_flag_uses_generic_even_when_fast_advertised() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.bin"), b"forced").expect("write");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let trash = FakeTrash::default();
    let kinds = Mutex::new(Vec::new());
    let sink = |k: CopyPathKind| kinds.lock().expect("lock").push(k);
    let ctx = ItemContext {
        provider: &provider,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        overwrite_backup: None,
        on_copy_path: Some(&sink),
        force_generic_copy: true,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };
    let item = PlanItem::copy_file(vp("/a.bin"), vp("/b.bin"), 6);
    match execute(&item, &ctx) {
        Executed::Done { bytes, .. } => assert_eq!(bytes, 6),
        other => panic!("expected Done, got {other:?}"),
    }
    assert_eq!(
        kinds.lock().expect("lock").as_slice(),
        &[CopyPathKind::Generic]
    );
}

/// The undo proof comes from the native path itself, whatever the size: a
/// copy is never made slower for the sake of Undo.
#[test]
#[cfg(any(target_os = "linux", windows))]
fn proof_required_local_copy_proves_itself_on_the_native_path() {
    assert_proof_required_copy(64 * 1024, CopyPathKind::Fast);
    assert_proof_required_copy(64 * 1024 + 1, CopyPathKind::Fast);
    assert_proof_required_copy(2 * 1024 * 1024, CopyPathKind::Fast);
}

#[cfg(any(target_os = "linux", windows))]
fn assert_proof_required_copy(len: usize, expected: CopyPathKind) {
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = vec![b'p'; len];
    std::fs::write(dir.path().join("a.bin"), &bytes).expect("source");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let trash = FakeTrash::default();
    let kinds = Mutex::new(Vec::new());
    let sink = |kind: CopyPathKind| kinds.lock().expect("copy kinds").push(kind);
    let ctx = ItemContext {
        provider: &provider,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: Some(quickthorn_vfs::StagingTag::new("durable-copy").expect("tag")),
        overwrite_backup: None,
        on_copy_path: Some(&sink),
        force_generic_copy: false,
        require_copy_proof: true,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };

    let outcome = execute(
        &PlanItem::copy_file(vp("/a.bin"), vp("/b.bin"), len as u64),
        &ctx,
    );

    let Executed::Done { mutations, .. } = outcome else {
        panic!("proof-producing copy must complete");
    };
    assert_eq!(
        kinds.lock().expect("copy kinds").as_slice(),
        &[expected],
        "{len} bytes"
    );
    assert!(
        matches!(
            mutations.as_slice(),
            [quickthorn_ops::ItemMutation::Created { .. }]
        ),
        "either path must return the strong proof used by undo"
    );
    assert_eq!(
        std::fs::read(dir.path().join("b.bin")).expect("destination"),
        bytes
    );
}

/// A multi-segment local fast copy must honour cancel at a segment boundary
/// within bounded delay, leave no published destination, and clean staging.
#[test]
fn local_fast_copy_cancel_stops_within_segment_bound_and_cleans_up() {
    use std::time::Instant;

    let dir = tempfile::tempdir().expect("tempdir");
    // Two 64 MiB segments so cancel after the first progress tick can stop
    // before publish (see FAST_COPY_SEGMENT_BYTES).
    let size = 128 * 1024 * 1024u64;
    {
        let mut f = std::fs::File::create(dir.path().join("big.bin")).expect("create");
        let chunk = vec![0x5Au8; 1024 * 1024];
        let mut left = size;
        while left > 0 {
            let n = left.min(chunk.len() as u64) as usize;
            std::io::Write::write_all(&mut f, &chunk[..n]).expect("write");
            left -= n as u64;
        }
    }
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let trash = FakeTrash::default();
    let control = Control::default();
    let ticks = Mutex::new(0u32);
    let progress = |bytes: u64| {
        *ticks.lock().expect("lock") += 1;
        if bytes > 0 {
            control.cancel();
        }
    };
    let kinds = Mutex::new(Vec::new());
    let sink = |k: CopyPathKind| kinds.lock().expect("lock").push(k);
    let ctx = ItemContext {
        provider: &provider,
        policy: ConflictPolicy::Fail,
        control: control.clone(),
        progress: Some(&progress),
        staging_tag: None,
        overwrite_backup: None,
        on_copy_path: Some(&sink),
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };
    let item = PlanItem::copy_file(vp("/big.bin"), vp("/out.bin"), size);
    let started = Instant::now();
    match execute(&item, &ctx) {
        Executed::Interrupted => {}
        other => panic!("expected Interrupted, got {other:?}"),
    }
    let elapsed = started.elapsed();
    // One segment is 64 MiB; cancel must not wait for the whole 128 MiB file.
    // Generous ceiling for slow CI disks — still far below a full-file copy.
    assert!(
        elapsed.as_secs() < 30,
        "cancel must take effect within the segment-bounded delay, took {elapsed:?}"
    );
    assert!(
        *ticks.lock().expect("lock") >= 1,
        "progress must have advanced at least once on the fast path"
    );
    assert!(
        !dir.path().join("out.bin").exists(),
        "cancelled fast copy must not publish a destination"
    );
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .expect("readdir")
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".quickthorn-staging.")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "cancelled fast copy must clean staging artefacts: {leftovers:?}"
    );
}

/// Pause mid-fast-copy stops at a segment boundary (same Interrupted contract
/// as the generic path — the job layer owns resume).
#[test]
fn local_fast_copy_pause_stops_at_segment_boundary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let size = 128 * 1024 * 1024u64;
    {
        let mut f = std::fs::File::create(dir.path().join("big.bin")).expect("create");
        let chunk = vec![0xA5u8; 1024 * 1024];
        let mut left = size;
        while left > 0 {
            let n = left.min(chunk.len() as u64) as usize;
            std::io::Write::write_all(&mut f, &chunk[..n]).expect("write");
            left -= n as u64;
        }
    }
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let trash = FakeTrash::default();
    let control = Control::default();
    let progress = |bytes: u64| {
        if bytes > 0 {
            control.pause();
        }
    };
    let ctx = ItemContext {
        provider: &provider,
        policy: ConflictPolicy::Fail,
        control: control.clone(),
        progress: Some(&progress),
        staging_tag: None,
        overwrite_backup: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };
    let item = PlanItem::copy_file(vp("/big.bin"), vp("/out.bin"), size);
    match execute(&item, &ctx) {
        Executed::Interrupted => {}
        other => panic!("expected Interrupted on pause, got {other:?}"),
    }
    assert!(
        !dir.path().join("out.bin").exists(),
        "paused fast copy must not publish a destination"
    );
}

/// Models a platform fast path such as macOS clonefile that reports one
/// completed-copy progress callback before publishing.
struct OneShotProgressFast {
    inner: LocalProvider,
    bytes: u64,
}

impl VfsProvider for OneShotProgressFast {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(path)
    }
    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        self.inner.write(path, opts)
    }
    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(path, mode)
    }
    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.rename(from, to, opts)
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::WatchStream> {
        self.inner.watch(path)
    }
    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.discard_incomplete(path, tag)
    }
    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: quickthorn_vfs::FastCopyOptions,
        on_segment: &mut dyn FnMut(quickthorn_vfs::FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::FastCopyReport> {
        if !on_segment(quickthorn_vfs::FastCopyProgress {
            bytes_copied: self.bytes,
        }) {
            return Err(VfsError::Other {
                message: "operation interrupted".to_owned(),
            });
        }
        self.inner.fast_copy(source, dest, opts, &mut |_| true)
    }
}

#[test]
fn one_shot_fast_progress_observes_control_changed_by_progress_sink() {
    for pause in [false, true] {
        let dir = tempfile::tempdir().expect("tempdir");
        let payload = vec![0x5Au8; 1024 * 1024];
        std::fs::write(dir.path().join("a.bin"), &payload).expect("write");
        let provider = OneShotProgressFast {
            inner: LocalProvider::new(dir.path().to_path_buf()),
            bytes: payload.len() as u64,
        };
        let trash = FakeTrash::default();
        let control = Control::default();
        let progress_values = Mutex::new(Vec::new());
        let progress = |bytes: u64| {
            progress_values.lock().expect("lock").push(bytes);
            if pause {
                control.pause();
            } else {
                control.cancel();
            }
        };
        let ctx = ItemContext {
            provider: &provider,
            policy: ConflictPolicy::Fail,
            control: control.clone(),
            progress: Some(&progress),
            staging_tag: None,
            overwrite_backup: None,
            on_copy_path: None,
            force_generic_copy: false,
            require_copy_proof: false,
            fast_write: false,
            source_stays: false,
            trash: &trash,
        };
        let item = PlanItem::copy_file(vp("/a.bin"), vp("/b.bin"), payload.len() as u64);

        match execute(&item, &ctx) {
            Executed::Interrupted => {}
            other => panic!("one-shot progress must observe changed control, got {other:?}"),
        }
        assert_eq!(
            progress_values.lock().expect("lock").as_slice(),
            &[payload.len() as u64],
            "the accepted one-shot progress callback must be the interruption boundary"
        );
        assert!(
            !dir.path().join("b.bin").exists(),
            "interrupted one-shot fast copy must not publish"
        );
    }
}

/// Provider that advertises fast_copy but always returns a typed fallback
/// signal — engine must fall through to generic once and record
/// `FallbackAfterFast`.
struct AlwaysFallbackFast {
    inner: LocalProvider,
    signal: VfsError,
    fast_calls: Mutex<u32>,
}

impl AlwaysFallbackFast {
    fn with_signal(inner: LocalProvider, signal: VfsError) -> Self {
        Self {
            inner,
            signal,
            fast_calls: Mutex::new(0),
        }
    }
}

impl VfsProvider for AlwaysFallbackFast {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        let mut caps = self.inner.capabilities();
        caps.metadata_no_follow = false;
        caps.read_bounded_no_follow = false;
        caps.fast_copy = true;
        caps
    }

    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(path)
    }
    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        self.inner.write(path, opts)
    }
    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(path, mode)
    }
    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.rename(from, to, opts)
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::WatchStream> {
        self.inner.watch(path)
    }
    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.discard_incomplete(path, tag)
    }
    fn fast_copy(
        &self,
        _source: &VPath,
        _dest: &VPath,
        _opts: quickthorn_vfs::FastCopyOptions,
        _on_segment: &mut dyn FnMut(quickthorn_vfs::FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::FastCopyReport> {
        *self.fast_calls.lock().expect("lock") += 1;
        Err(match &self.signal {
            VfsError::CrossDevice { from, to } => VfsError::CrossDevice {
                from: from.clone(),
                to: to.clone(),
            },
            VfsError::FastCopyFallback { message } => VfsError::FastCopyFallback {
                message: message.clone(),
            },
            other => VfsError::InvalidInput {
                message: format!("test stub only injects typed fallbacks, got {other:?}"),
            },
        })
    }
}

#[test]
fn typed_fast_copy_fallback_runs_generic_once_and_records_fallback_after_fast() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.bin"), b"fallback-payload").expect("write");
    let inner = LocalProvider::new(dir.path().to_path_buf());
    let provider = AlwaysFallbackFast::with_signal(
        inner,
        VfsError::FastCopyFallback {
            message: "injected".into(),
        },
    );
    let trash = FakeTrash::default();
    let kinds = Mutex::new(Vec::new());
    let sink = |k: CopyPathKind| kinds.lock().expect("lock").push(k);
    let ctx = ItemContext {
        provider: &provider,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        overwrite_backup: None,
        on_copy_path: Some(&sink),
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };
    let item = PlanItem::copy_file(vp("/a.bin"), vp("/b.bin"), 16);
    match execute(&item, &ctx) {
        Executed::Done { bytes, .. } => assert_eq!(bytes, 16),
        other => panic!("expected Done via generic after fallback, got {other:?}"),
    }
    assert_eq!(*provider.fast_calls.lock().expect("lock"), 1);
    assert_eq!(
        kinds.lock().expect("lock").as_slice(),
        &[CopyPathKind::FallbackAfterFast]
    );
    assert_eq!(
        std::fs::read(dir.path().join("b.bin")).expect("read"),
        b"fallback-payload"
    );
}

#[test]
fn cross_device_fast_copy_fallback_is_silent_and_singular() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.bin"), b"exdev-payload").expect("write");
    let inner = LocalProvider::new(dir.path().to_path_buf());
    let provider = AlwaysFallbackFast::with_signal(
        inner,
        VfsError::CrossDevice {
            from: "/a.bin".into(),
            to: "/b.bin".into(),
        },
    );
    let trash = FakeTrash::default();
    let kinds = Mutex::new(Vec::new());
    let sink = |k: CopyPathKind| kinds.lock().expect("lock").push(k);
    let ctx = ItemContext {
        provider: &provider,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        overwrite_backup: None,
        on_copy_path: Some(&sink),
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
    };
    let item = PlanItem::copy_file(vp("/a.bin"), vp("/b.bin"), 13);
    match execute(&item, &ctx) {
        Executed::Done { bytes, .. } => assert_eq!(bytes, 13),
        other => panic!("expected Done via generic after CrossDevice, got {other:?}"),
    }
    assert_eq!(*provider.fast_calls.lock().expect("lock"), 1);
    assert_eq!(
        kinds.lock().expect("lock").as_slice(),
        &[CopyPathKind::FallbackAfterFast]
    );
}
