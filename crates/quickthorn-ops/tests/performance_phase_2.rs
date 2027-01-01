//! Deterministic correctness and batching regressions for Performance Phase 2.

#![allow(clippy::expect_used, clippy::panic)]
// Some helpers serve only the tests that macOS leaves out.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

use std::sync::Arc;

use quickthorn_ops::{
    ConflictPolicy, Engine, EngineUndoStatus, JobRequest, JobSpec, JobState, Journal,
    ProviderIdentity,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, DeleteMode, FastCopyOptions, FastCopyProgress, FastCopyReport,
    GuardedDeleteOutcome, ListOptions, ListingStream, LocalProvider, Metadata, MountTable,
    MountedProvider, MutationProof, ProviderKind, ReadHandle, RenameOptions, StagingTag,
    UndoBackupTag, VPath, VfsError, VfsProvider, WriteHandle, WriteOptions,
};

use crate::parallel_support::{effect_shapes, open_engine, read_journal, tree, vp};

struct CrossDeviceMoveProvider {
    inner: Arc<dyn VfsProvider + Send + Sync>,
}

impl VfsProvider for CrossDeviceMoveProvider {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn parallel_items(&self) -> usize {
        self.inner.parallel_items()
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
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

    fn rename(&self, from: &VPath, to: &VPath, _opts: RenameOptions) -> quickthorn_vfs::Result<()> {
        Err(VfsError::CrossDevice {
            from: from.display(),
            to: to.display(),
        })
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
fn disjoint_same_volume_moves_run_in_one_parallel_batch_and_undo_cleanly() {
    let build = |width: usize| {
        let mut b = FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .parallel_items(width);
        let mut sources = Vec::new();
        for i in 0..16usize {
            let p = format!("/src/f_{i:02}.txt");
            b = b.file_with_content(&p, format!("payload-{i:02}").into_bytes());
            sources.push(vp(&p));
        }
        (Arc::new(b.build()), sources)
    };

    let (vfs_serial, sources_serial) = build(1);
    let (vfs_par, sources_par) = build(4);

    let dir_s = tempfile::tempdir().expect("tempdir");
    let eng_s = open_engine(
        Arc::clone(&vfs_serial) as Arc<_>,
        &dir_s.path().join("q.jsonl"),
    );
    let id_s = eng_s
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: sources_serial,
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit serial");
    assert_eq!(eng_s.wait(id_s), Some(JobState::Completed));
    let serial_effects = effect_shapes(eng_s.undo_facts(id_s).expect("facts").effects());

    let dir_p = tempfile::tempdir().expect("tempdir");
    let journal_p = dir_p.path().join("q.jsonl");
    let eng_p = open_engine(Arc::clone(&vfs_par) as Arc<_>, &journal_p);
    let id_p = eng_p
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: sources_par,
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit parallel");
    assert_eq!(eng_p.wait(id_p), Some(JobState::Completed));
    let par_effects = effect_shapes(eng_p.undo_facts(id_p).expect("facts").effects());
    assert_eq!(par_effects, serial_effects);
    assert_eq!(
        tree(&*vfs_par, &vp("/dst")),
        tree(&*vfs_serial, &vp("/dst"))
    );
    assert_eq!(
        tree(&*vfs_par, &vp("/src")),
        tree(&*vfs_serial, &vp("/src"))
    );

    let journal = read_journal(&journal_p, id_p);
    assert_eq!(
        journal.batch_indices(),
        vec![(0..16).collect::<Vec<usize>>()],
        "16 disjoint moves must execute in one StartedBatch"
    );
    assert!(journal.serial_started.is_empty());

    assert!(matches!(eng_p.undo_status(), EngineUndoStatus::Ready(_)));
    let undo = eng_p.submit_undo().expect("undo");
    assert_eq!(eng_p.wait(undo), Some(JobState::Completed));
    for i in 0..16usize {
        assert!(vfs_par.metadata(&vp(&format!("/src/f_{i:02}.txt"))).is_ok());
        assert!(vfs_par
            .metadata(&vp(&format!("/dst/f_{i:02}.txt")))
            .is_err());
    }
}

#[test]
fn cross_device_moves_in_parallel_batch_fall_back_cleanly_to_serial_expansion() {
    let mut b = FakeVfs::builder().dir("/src").dir("/dst").parallel_items(4);
    let mut sources = Vec::new();
    for i in 0..6usize {
        let p = format!("/src/item_{i}.bin");
        b = b.file_with_content(&p, format!("cross-{i}").into_bytes());
        sources.push(vp(&p));
    }
    let inner = Arc::new(b.build());
    let provider: Arc<dyn VfsProvider + Send + Sync> = Arc::new(CrossDeviceMoveProvider {
        inner: Arc::clone(&inner) as Arc<_>,
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let engine = open_engine(provider, &dir.path().join("q.jsonl"));
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources,
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    for i in 0..6usize {
        assert!(inner.metadata(&vp(&format!("/src/item_{i}.bin"))).is_err());
        assert!(inner.metadata(&vp(&format!("/dst/item_{i}.bin"))).is_ok());
    }
}

#[test]
fn sibling_dirs_batch_in_parallel_for_copy_and_delete_preserving_order() {
    let mut b = FakeVfs::builder()
        .dir("/src")
        .dir("/src/root")
        .dir("/dst")
        .parallel_items(4);
    for d in 0..8usize {
        b = b.dir(&format!("/src/root/sub_{d:02}"));
        for f in 0..3usize {
            b = b.file_with_content(
                &format!("/src/root/sub_{d:02}/f_{f}.txt"),
                format!("d{d}-f{f}").into_bytes(),
            );
        }
    }
    let vfs = Arc::new(b.build());
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("q.jsonl");
    let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &journal_path);

    let copy_id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/root")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("copy");
    assert_eq!(engine.wait(copy_id), Some(JobState::Completed));

    let copy_journal = read_journal(&journal_path, copy_id);
    // Item 0 is EnsureDir(/dst/root) serial; items 1..=8 are 8 sibling EnsureDir
    // batched together; items 9..=32 are 24 CopyFile batched together.
    assert_eq!(
        copy_journal.batch_indices(),
        vec![(1..9).collect::<Vec<_>>(), (9..33).collect::<Vec<_>>()],
        "sibling EnsureDirs and files must form two clean parallel batches"
    );

    let del_id = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/dst/root")],
                recursive: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("delete");
    assert_eq!(engine.wait(del_id), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/dst/root")).is_err());

    let del_journal = read_journal(&journal_path, del_id);
    // Items 0..=23 are 24 RemoveFile batched together; items 24..=31 are 8
    // sibling RemoveDir batched together; item 32 is RemoveDir(/dst/root) serial.
    assert_eq!(
        del_journal.batch_indices(),
        vec![(0..24).collect::<Vec<_>>(), (24..32).collect::<Vec<_>>()],
        "files and sibling RemoveDirs must form two clean parallel batches"
    );
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn cross_mount_local_copy_uses_fast_copy_and_remains_undoable() {
    let first = tempfile::tempdir().expect("first mount");
    let second = tempfile::tempdir().expect("second mount");
    std::fs::write(first.path().join("small.txt"), b"hello cross mount").expect("write");
    std::fs::write(first.path().join("large.bin"), vec![0xAB_u8; 128 * 1024]).expect("write");

    let mut table = MountTable::new();
    table.mount(
        vp("/a"),
        Arc::new(LocalProvider::new(first.path().to_path_buf())),
    );
    table.mount(
        vp("/b"),
        Arc::new(LocalProvider::new(second.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let identity = ProviderIdentity::new(
        mounted
            .stable_undo_identity()
            .expect("mounted local identity"),
    );
    let queue = tempfile::tempdir().expect("queue");
    let engine = Engine::open_with_provider_identity(
        mounted.as_provider(),
        identity,
        Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");

    // Job 1: small cross-mount file (<= 64 KiB) uses proof-producing fast_copy
    // and remains fully undoable.
    let small_job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a/small.txt")],
                destination: vp("/b"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit small");
    assert_eq!(engine.wait(small_job), Some(JobState::Completed));
    assert_eq!(
        std::fs::read(second.path().join("small.txt")).expect("read small"),
        b"hello cross mount"
    );
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));
    let undo = engine.submit_undo().expect("undo");
    assert_eq!(engine.wait(undo), Some(JobState::Completed));
    assert!(!second.path().join("small.txt").exists());

    // Job 2: large cross-mount file (> 64 KiB) takes the native cross-mount
    // fast_copy path without streaming-hash overhead and lands byte-exact.
    let large_job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a/large.bin")],
                destination: vp("/b"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit large");
    assert_eq!(engine.wait(large_job), Some(JobState::Completed));
    assert_eq!(
        std::fs::read(second.path().join("large.bin")).expect("read large"),
        vec![0xAB_u8; 128 * 1024]
    );
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn local_copy_batch_step_copies_small_and_large_files_skips_collision_and_undoes_cleanly() {
    let root = tempfile::tempdir().expect("root");
    let src = root.path().join("src");
    let dst = root.path().join("dst");
    std::fs::create_dir_all(&src).expect("src");
    std::fs::create_dir_all(&dst).expect("dst");

    let mut small_sources = Vec::new();
    for i in 0..80 {
        let name = format!("f_{i:03}.txt");
        std::fs::write(src.join(&name), format!("payload-{i}")).expect("write small");
        small_sources.push(vp(&format!("/src/{name}")));
    }
    std::fs::write(src.join("collide.txt"), b"incoming").expect("write collide src");
    std::fs::write(dst.join("collide.txt"), b"original").expect("write collide dst");
    small_sources.push(vp("/src/collide.txt"));

    let local = Arc::new(LocalProvider::new(root.path().to_path_buf()));
    let identity = ProviderIdentity::new(local.stable_undo_identity().expect("local identity"));
    let queue = tempfile::tempdir().expect("queue");
    let engine = Engine::open_with_provider_identity(
        local as Arc<dyn VfsProvider + Send + Sync>,
        identity,
        Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");

    // Job 1: 80 small files + 1 collision under Skip — every created file gets a
    // valid strong proof via copy_batch_step and Undo removes all 80 cleanly.
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: small_sources,
                destination: vp("/dst"),
            },
            ConflictPolicy::Skip,
        ))
        .expect("submit copy");
    assert_eq!(
        engine.wait(job),
        Some(JobState::CompletedWithErrors),
        "skipped collision produces CompletedWithErrors with zero failures: {:?}",
        engine.failures(job, 0, 10)
    );
    assert_eq!(engine.failures(job, 0, 10).expect("failures").total, 0);
    assert_eq!(engine.job(job).expect("summary").skipped, 1);

    for i in 0..80 {
        let name = format!("f_{i:03}.txt");
        assert_eq!(
            std::fs::read_to_string(dst.join(&name)).expect("read copied"),
            format!("payload-{i}")
        );
    }
    assert_eq!(
        std::fs::read(dst.join("collide.txt")).expect("read collide"),
        b"original"
    );

    assert!(
        matches!(engine.undo_status(), EngineUndoStatus::Ready(_)),
        "unexpected undo status: {:?}",
        engine.undo_status()
    );
    let undo = engine.submit_undo().expect("undo");
    assert_eq!(engine.wait(undo), Some(JobState::Completed));
    for i in 0..80 {
        let name = format!("f_{i:03}.txt");
        assert!(!dst.join(&name).exists(), "{name} should be undone");
    }
    assert_eq!(
        std::fs::read(dst.join("collide.txt")).expect("skipped file intact"),
        b"original"
    );

    // Job 2: mixed small files + >64 KiB large file under Ask — copy_batch_step
    // handles small files in batch and falls back cleanly for the large file.
    let dst2 = root.path().join("dst2");
    std::fs::create_dir_all(&dst2).expect("dst2");
    std::fs::write(src.join("large.bin"), vec![0x5Au8; 96 * 1024]).expect("write large");
    let mut mixed_sources: Vec<VPath> =
        (0..40).map(|i| vp(&format!("/src/f_{i:03}.txt"))).collect();
    mixed_sources.push(vp("/src/large.bin"));
    let job2 = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: mixed_sources,
                destination: vp("/dst2"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit mixed copy");
    assert_eq!(engine.wait(job2), Some(JobState::Completed));
    for i in 0..40 {
        let name = format!("f_{i:03}.txt");
        assert_eq!(
            std::fs::read_to_string(dst2.join(&name)).expect("read copied"),
            format!("payload-{i}")
        );
    }
    assert_eq!(
        std::fs::read(dst2.join("large.bin")).expect("read large"),
        vec![0x5Au8; 96 * 1024]
    );
}

#[test]
fn delete_children_executes_deferred_and_removes_targets_cleanly() {
    let root = tempfile::tempdir().expect("tempdir");
    let bulk = root.path().join("bulk");
    std::fs::create_dir_all(&bulk).expect("bulk dir");
    let mut names = Vec::new();
    for i in 0..80usize {
        let name = format!("f_{i:03}.txt");
        std::fs::write(bulk.join(&name), format!("data-{i}")).expect("write");
        names.push(quickthorn_vfs::VfsName::from(name));
    }
    std::fs::write(bulk.join("keep.txt"), b"stay").expect("keep");

    let local = Arc::new(quickthorn_vfs::LocalProvider::new(
        root.path().to_path_buf(),
    ));
    let provider: Arc<dyn VfsProvider + Send + Sync> = local.clone();
    let journal_dir = tempfile::tempdir().expect("journal");
    let engine = Engine::open_with_provider_identity(
        provider,
        quickthorn_ops::ProviderIdentity::new(
            local.stable_undo_identity().expect("local identity"),
        ),
        Journal::open(journal_dir.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");

    let id = engine
        .submit_deferred(JobSpec::new(
            JobRequest::DeleteChildren {
                parent: vp("/bulk"),
                names: names.into(),
                recursive: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit DeleteChildren");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    for i in 0..80usize {
        assert!(!bulk.join(format!("f_{i:03}.txt")).exists());
    }
    assert_eq!(
        std::fs::read(bulk.join("keep.txt")).expect("keep remains"),
        b"stay"
    );
}

/// Copies and moves of 150 files where some, or most, names are taken: every
/// choice gives each file what it gives one at a time, and undo puts all back.
#[test]
fn every_conflict_choice_works_in_batches_and_undoes() {
    use ConflictPolicy::{Overwrite, OverwriteOlder, Rename};

    for policy in [Overwrite, OverwriteOlder, Rename] {
        for (moves, taken) in [(false, 10), (true, 10), (false, 140), (true, 140)] {
            let root = tempfile::tempdir().expect("root");
            let (src, dst) = (root.path().join("src"), root.path().join("dst"));
            std::fs::create_dir_all(&src).expect("src");
            std::fs::create_dir_all(&dst).expect("dst");
            let name = |i: usize| format!("f_{i:03}.txt");
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
            for i in 0..150 {
                std::fs::write(src.join(name(i)), format!("new-{i}")).expect("source");
                if i < taken {
                    let there = std::fs::File::create(dst.join(name(i))).expect("there");
                    std::io::Write::write_all(&mut &there, b"old").expect("there");
                    there.set_modified(old).expect("time");
                }
            }
            let files = || {
                let mut files: Vec<_> = [&src, &dst]
                    .into_iter()
                    .flat_map(|dir| std::fs::read_dir(dir).expect("list"))
                    .map(|entry| entry.expect("entry").path())
                    .map(|path| (std::fs::read(&path).expect("read"), path))
                    .collect();
                files.sort();
                files
            };
            let before = files();
            let local = Arc::new(LocalProvider::new(root.path().to_path_buf()));
            let identity = ProviderIdentity::new(local.stable_undo_identity().expect("identity"));
            let queue = tempfile::tempdir().expect("queue");
            let engine = Engine::open_with_provider_identity(
                local,
                identity,
                Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
                |_| {},
            )
            .expect("engine");
            let sources = (0..150).map(|i| vp(&format!("/src/{}", name(i)))).collect();
            let destination = vp("/dst");
            let request = if moves {
                JobRequest::Move {
                    sources,
                    destination,
                }
            } else {
                JobRequest::Copy {
                    sources,
                    destination,
                }
            };
            let job = engine.submit(JobSpec::new(request, policy)).expect("job");
            let case = format!("{policy:?} moves={moves} taken={taken}");
            assert_eq!(engine.wait(job), Some(JobState::Completed), "{case}");
            for i in 0..150 {
                let read = |name: String| std::fs::read_to_string(dst.join(name)).expect("read");
                let new = format!("new-{i}");
                if policy == Rename && i < taken {
                    assert_eq!(read(name(i)), "old", "{case} {i}");
                    assert_eq!(read(format!("f_{i:03} (2).txt")), new, "{case} {i}");
                } else {
                    assert_eq!(read(name(i)), new, "{case} {i}");
                }
                assert_eq!(src.join(name(i)).exists(), !moves, "{case} {i}");
            }
            if policy != Rename {
                // Old files set aside together share one wait for the disk.
                let journal = std::fs::read_to_string(queue.path().join("queue.jsonl"));
                let journal = journal.expect("journal");
                let owned: Vec<_> = journal
                    .lines()
                    .map(|line| line.starts_with("{\"BackupOwned\""))
                    .collect();
                let groups = owned.windows(2).filter(|pair| *pair == [false, true]);
                let groups = groups.count();
                assert!(groups <= taken / 8 + 2, "{case}: {groups} groups");
            }
            if cfg!(target_os = "macos") {
                continue; // no Undo there yet
            }
            let undo = engine
                .submit_undo()
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            assert_eq!(engine.wait(undo), Some(JobState::Completed), "{case}");
            assert!(files() == before, "{case}");
        }
    }
}

/// On a name freed within the last 15 seconds Windows gives a file the creation
/// time of the one that was there before. Undo took it for another file.
// Undo needs file identities that macOS does not give yet.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn moves_onto_names_freed_a_moment_ago_can_be_undone() {
    for count in [1, 80] {
        let root = tempfile::tempdir().expect("root");
        let (src, dst) = (root.path().join("src"), root.path().join("dst"));
        std::fs::create_dir_all(&src).expect("src");
        std::fs::create_dir_all(&dst).expect("dst");
        let name = |i: usize| format!("f_{i:03}.txt");
        for i in 0..count {
            std::fs::write(dst.join(name(i)), "old").expect("old");
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        for i in 0..count {
            std::fs::write(src.join(name(i)), "new").expect("new");
            std::fs::remove_file(dst.join(name(i))).expect("free the name");
        }
        let local = Arc::new(LocalProvider::new(root.path().to_path_buf()));
        let identity = ProviderIdentity::new(local.stable_undo_identity().expect("identity"));
        let queue = tempfile::tempdir().expect("queue");
        let engine = Engine::open_with_provider_identity(
            local,
            identity,
            Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
            |_| {},
        )
        .expect("engine");
        let job = engine
            .submit(JobSpec::new(
                JobRequest::Move {
                    sources: (0..count)
                        .map(|i| vp(&format!("/src/{}", name(i))))
                        .collect(),
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("move");
        assert_eq!(engine.wait(job), Some(JobState::Completed));
        let undo = engine
            .submit_undo()
            .unwrap_or_else(|error| panic!("{count}: {error}"));
        assert_eq!(engine.wait(undo), Some(JobState::Completed));
        for i in 0..count {
            assert!(src.join(name(i)).exists() && !dst.join(name(i)).exists());
        }
        let redo = engine
            .submit_redo()
            .unwrap_or_else(|error| panic!("{count}: {error}"));
        assert_eq!(engine.wait(redo), Some(JobState::Completed));
        for i in 0..count {
            assert!(dst.join(name(i)).exists());
        }
    }
}

fn engine_on(root: &std::path::Path, queue: &std::path::Path) -> Engine {
    let local = Arc::new(LocalProvider::new(root.to_path_buf()));
    let identity = ProviderIdentity::new(local.stable_undo_identity().expect("identity"));
    Engine::open_with_provider_identity(
        local,
        identity,
        Journal::open(queue.join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine")
}

/// Moving a folder onto one with the same name used to copy every file and
/// delete the originals, even on the same drive.
// Undo needs file identities that macOS does not give yet.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn merging_folders_on_one_drive_moves_by_name_and_undoes() {
    use ConflictPolicy::{Overwrite, Skip};

    for policy in [Overwrite, Skip] {
        let root = tempfile::tempdir().expect("root");
        let queue = tempfile::tempdir().expect("queue");
        let write = |path: String, content: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(path, content).expect("file");
        };
        for i in 0..40 {
            write(format!("from/pics/both/{i}.txt"), &format!("new {i}"));
            write(format!("from/pics/only/deep/{i}.txt"), &format!("only {i}"));
            if i < 10 {
                write(format!("to/pics/both/{i}.txt"), "old");
            }
        }
        write("from/pics/top.txt".into(), "top");
        write("from/more/file.txt".into(), "more");
        write("to/more/there.txt".into(), "there");
        write("to/pics/there.txt".into(), "there");
        std::fs::create_dir(root.path().join("from/pics/empty")).expect("empty");
        let local = LocalProvider::new(root.path().to_path_buf());
        let before = tree(&local, &VPath::root());
        let engine = engine_on(root.path(), queue.path());
        let job = engine
            .submit(JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/from/pics"), vp("/from/more")],
                    destination: vp("/to"),
                },
                policy,
            ))
            .expect("job");
        let ends = match policy {
            Skip => JobState::CompletedWithErrors,
            _ => JobState::Completed,
        };
        assert_eq!(engine.wait(job), Some(ends), "{policy:?}");

        let read = |path: String| std::fs::read_to_string(root.path().join(path)).ok();
        for i in 0..40 {
            let kept = policy == Skip && i < 10;
            let new = format!("new {i}");
            let there = if kept { "old" } else { &new };
            assert_eq!(
                read(format!("to/pics/both/{i}.txt")).as_deref(),
                Some(there)
            );
            assert_eq!(read(format!("from/pics/both/{i}.txt")), kept.then_some(new));
            let only = read(format!("to/pics/only/deep/{i}.txt"));
            assert_eq!(only, Some(format!("only {i}")));
        }
        assert_eq!(read("to/pics/top.txt".into()).as_deref(), Some("top"));
        assert_eq!(read("to/pics/there.txt".into()).as_deref(), Some("there"));
        assert!(root.path().join("to/pics/empty").is_dir());
        assert_eq!(root.path().join("from/pics").exists(), policy == Skip);
        // Nothing was skipped in this one.
        assert!(!root.path().join("from/more").exists());

        // Planned as moves up front: 40 files, `top.txt`, `only` and `empty` as
        // they are, `file.txt`, and the three folders that this empties.
        let journal = std::fs::read_to_string(queue.path().join("queue.jsonl")).expect("journal");
        assert!(!journal.contains("CopyFile"), "{policy:?}");
        assert!(!journal.contains("{\"Expanded\""), "{policy:?}");
        assert_eq!(engine.job(job).expect("job").progress.items_total, 47);

        let undo = engine
            .submit_undo()
            .unwrap_or_else(|error| panic!("{policy:?}: {error}"));
        assert_eq!(engine.wait(undo), Some(JobState::Completed), "{policy:?}");
        assert!(tree(&local, &VPath::root()) == before, "{policy:?}");
    }
}

/// A folder moved to where it already is must not merge with itself: that would
/// remove the empty folders in it.
#[test]
fn moving_a_folder_to_its_own_place_changes_nothing() {
    let root = tempfile::tempdir().expect("root");
    let queue = tempfile::tempdir().expect("queue");
    std::fs::create_dir_all(root.path().join("parent/empty")).expect("empty");
    std::fs::create_dir_all(root.path().join("parent/full/empty")).expect("full");
    std::fs::write(root.path().join("parent/full/file.txt"), "file").expect("file");
    let local = LocalProvider::new(root.path().to_path_buf());
    let before = tree(&local, &VPath::root());
    let engine = engine_on(root.path(), queue.path());
    for destination in ["/parent", "/PARENT"] {
        if !root.path().join(&destination[1..]).exists() {
            continue; // names differ by case here
        }
        let job = engine
            .submit(JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/parent/empty"), vp("/parent/full")],
                    destination: vp(destination),
                },
                ConflictPolicy::Overwrite,
            ))
            .expect("job");
        assert_eq!(engine.wait(job), Some(JobState::Completed), "{destination}");
        assert!(tree(&local, &VPath::root()) == before, "{destination}");
    }
}

/// Files with one name from two folders replace the same old file: the last one
/// stays, and the old one is not lost on the way.
// Without Undo, macOS does not keep the replaced files.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn two_sources_for_one_taken_name_replace_it_in_order() {
    let root = tempfile::tempdir().expect("root");
    let queue = tempfile::tempdir().expect("queue");
    let folders = ["a", "b", "to"];
    for folder in folders {
        std::fs::create_dir(root.path().join(folder)).expect("folder");
        for i in 0..20 {
            let path = root.path().join(format!("{folder}/{i}.txt"));
            std::fs::write(path, format!("{folder} {i}")).expect("file");
        }
    }
    let engine = engine_on(root.path(), queue.path());
    let sources = folders[..2]
        .iter()
        .flat_map(|folder| (0..20).map(move |i| vp(&format!("/{folder}/{i}.txt"))));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: sources.collect(),
                destination: vp("/to"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("job");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    // The replaced files are hidden from Quickthorn's own listing.
    let whole: Vec<_> = std::fs::read_dir(root.path().join("to"))
        .expect("list")
        .map(|entry| std::fs::read(entry.expect("entry").path()).expect("read"))
        .collect();
    for i in 0..20 {
        let path = root.path().join(format!("to/{i}.txt"));
        assert_eq!(
            std::fs::read_to_string(path).expect("file"),
            format!("b {i}")
        );
        assert!(
            whole.contains(&format!("to {i}").into_bytes()),
            "old {i} is kept"
        );
    }
}
