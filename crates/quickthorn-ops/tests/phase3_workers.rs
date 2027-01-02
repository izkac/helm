//! UX audit E1: worker creation is bounded per job, not per 64-file batch.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ListOptions, VPath, VfsError, VfsProvider};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
struct ThreadRecordingProvider {
    inner: Arc<FakeVfs>,
    threads: Mutex<HashSet<std::thread::ThreadId>>,
    identity_checks: std::sync::atomic::AtomicU64,
    source_stays: Mutex<Vec<bool>>,
}
fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("path")
}
impl VfsProvider for ThreadRecordingProvider {
    fn stable_undo_identity(&self) -> Option<String> {
        self.identity_checks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some("phase3-native-shape".into())
    }
    fn fast_copy(
        &self,
        source: &VPath,
        target: &VPath,
        opts: quickthorn_vfs::FastCopyOptions,
        on_segment: &mut dyn FnMut(quickthorn_vfs::FastCopyProgress) -> bool,
    ) -> Result<quickthorn_vfs::FastCopyReport, VfsError> {
        self.source_stays
            .lock()
            .expect("source_stays")
            .push(opts.source_stays);
        // A native-shaped final segment, backed by real FakeVfs byte effects.
        let mut reader = self.read(source)?;
        let mut writer = self.inner.write(
            target,
            quickthorn_vfs::WriteOptions {
                staging_tag: opts.staging_tag,
                require_proof: opts.require_proof,
                no_replace: opts.no_replace,
                direct_new_file: opts.direct_new_file,
            },
        )?;
        let mut bytes = 0;
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            writer.write_all(&buffer[..count])?;
            bytes += count as u64;
        }
        if !on_segment(quickthorn_vfs::FastCopyProgress {
            bytes_copied: bytes,
        }) {
            writer.abandon();
            return Err(VfsError::Other {
                message: "copy interrupted".into(),
            });
        }
        writer.finish()?;
        Ok(quickthorn_vfs::FastCopyReport {
            bytes_copied: bytes,
            mechanism: quickthorn_vfs::FastCopyMechanism::ReadWrite,
            proof: None,
        })
    }

    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            fast_copy: true,
            strong_mutation_proof: false,
            undo_backup: false,
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            set_mtime: false,
            set_windows_attrs: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            set_posix_mode: false,
            ..self.inner.capabilities()
        }
    }

    fn parallel_items(&self) -> usize {
        4
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.inner.metadata(path)
    }

    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.inner.list(path, opts)
    }

    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        self.threads
            .lock()
            .expect("threads")
            .insert(std::thread::current().id());
        self.inner.read(path)
    }

    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        self.inner.write(path, opts)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
        self.inner.delete(path, mode)
    }

    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> Result<(), VfsError> {
        if from.segments().first() != to.segments().first() {
            return Err(VfsError::CrossDevice {
                from: from.display(),
                to: to.display(),
            });
        }
        self.inner.rename(from, to, opts)
    }

    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> Result<(), VfsError> {
        self.inner.discard_incomplete(path, tag)
    }
}

#[test]
fn phase3_workers_are_reused_across_copy_batches() {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst").parallel_items(4);
    let mut sources = Vec::new();
    for index in 0..300 {
        let path = format!("/src/{index:03}");
        builder = builder.file_with_content(&path, vec![1; 500]);
        sources.push(vp(&path));
    }
    let provider = Arc::new(ThreadRecordingProvider {
        inner: Arc::new(builder.build()),
        threads: Mutex::new(HashSet::new()),
        identity_checks: Default::default(),
        source_stays: Default::default(),
    });
    let dir = tempfile::tempdir().expect("journal root");
    let engine = Engine::open_with_provider_identity(
        provider.clone() as Arc<_>,
        quickthorn_ops::ProviderIdentity::new("phase3-native-shape"),
        quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources,
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(engine.job(id).expect("job").progress.items_done, 300);
    let summary = engine.job(id).expect("job");
    assert_eq!(summary.progress.bytes_done, 150_000);
    assert!(
        provider
            .identity_checks
            .load(std::sync::atomic::Ordering::Relaxed)
            < 16,
        "irreversible outcomes do not need a storage-identity binding for every file"
    );
    assert!(
        summary.generation <= 310,
        "small files must settle bytes and items together, avoiding duplicate queue updates: {}",
        summary.generation
    );
    assert!(
        provider.threads.lock().expect("threads").len() <= 4,
        "copying 300 files must reuse the provider's four workers"
    );
    for index in 0..300 {
        assert_eq!(
            provider
                .metadata(&vp(&format!("/dst/{index:03}")))
                .expect("output")
                .size,
            500
        );
    }
}

/// A provider may leave much of a copy in memory when the source stays. After
/// a move it is gone, and a power cut would then lose the file.
#[test]
fn only_a_copy_tells_the_provider_that_the_source_stays() {
    let provider = Arc::new(ThreadRecordingProvider {
        inner: Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .dir("/dst")
                .file_with_content("/src/file", vec![1; 500_000])
                .build(),
        ),
        threads: Mutex::new(HashSet::new()),
        identity_checks: Default::default(),
        source_stays: Default::default(),
    });
    let engine = Engine::new(provider.clone() as Arc<_>, |_| {});
    let copy = JobRequest::CopyTo {
        source: vp("/src/file"),
        target: vp("/dst/copied"),
    };
    let moved = JobRequest::MoveTo {
        source: vp("/src/file"),
        target: vp("/dst/moved"),
    };
    for (request, expected) in [(copy, true), (moved, false)] {
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Fail))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        let seen = std::mem::take(&mut *provider.source_stays.lock().expect("source_stays"));
        assert_eq!(seen, [expected]);
    }
    assert!(provider.metadata(&vp("/src/file")).is_err());
}
