use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_ops::{
    ConflictPolicy, Engine, ErrorPolicy, FailureDecision, JobRequest, JobSpec, JobState,
    TransferOptions,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    Capabilities, FastCopyOptions, FastCopyProgress, FastCopyReport, LocalProvider, Metadata,
    MountTable, MountedProvider, ReadHandle, VPath, VfsError, VfsProvider, WriteHandle,
    WriteOptions,
};

use crate::parallel_support::{open_engine, vp};

fn verified(request: JobRequest, conflict: ConflictPolicy) -> JobSpec {
    JobSpec::new(request, conflict).with_transfer_options(TransferOptions {
        verify: true,
        ..TransferOptions::default()
    })
}

fn copy() -> JobRequest {
    JobRequest::CopyTo {
        source: vp("/source"),
        target: vp("/target"),
    }
}

fn expect_bytes(provider: &dyn VfsProvider, name: &str, expected: &[u8]) {
    let bytes = provider
        .read(&vp(name))
        .and_then(|mut reader| reader.read_to_end());
    assert_eq!(bytes.as_deref(), Ok(expected), "{name}");
}

#[test]
fn matching_copy_streams_source_once_and_reads_staging_once() {
    let source = vec![0x70; 3 * 1024 * 1024];
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", &source[..])
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let job = engine
        .submit(verified(copy(), ConflictPolicy::Fail))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(vfs.call_count(OpKind::Read), ["/source"].len() as u64);
    assert_eq!(
        vfs.call_count(OpKind::StagedReadback),
        ["/target"].len() as u64
    );
    assert_eq!(vfs.staged_readback_bytes(), source.len() as u64);
    assert_eq!(
        engine.job(job).unwrap().verified_files,
        ["/target"].len() as u64
    );
    expect_bytes(&*vfs, "/target", &source);
}

#[test]
fn mismatch_leaves_no_publication_backup_or_undo_effect() {
    let old = b"original occupant";
    for occupied in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut builder = FakeVfs::builder().file_with_content("/source", b"copy payload");
        if occupied {
            builder = builder.file_with_content("/target", old);
        }
        let vfs = Arc::new(builder.build());
        vfs.schedule(FaultRule::corrupt_staged_byte(0).on_path(&vp("/target")));
        let engine = open_engine(vfs.clone(), &dir.path().join("queue"));
        let job = engine
            .submit(verified(copy(), ConflictPolicy::Overwrite))
            .unwrap();
        assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
        if occupied {
            expect_bytes(&*vfs, "/target", old);
        } else {
            assert!(matches!(
                vfs.metadata(&vp("/target")),
                Err(VfsError::NotFound { .. })
            ));
        }
        assert_eq!(vfs.in_flight_writes(), 0);
        assert_eq!(vfs.call_count(OpKind::StashUndoBackup), 0);
        assert!(engine.undo_facts(job).unwrap().effects().is_empty());
        assert!(matches!(
            &engine.failures(job, 0, 1).unwrap().failures[0].error,
            VfsError::VerifyMismatch { path } if path == "/target"
        ));
    }
}

#[test]
fn verified_move_with_a_durable_overwrite_preserves_both_files_on_mismatch() {
    let old = b"original occupant";
    let source = b"move payload";
    let dir = tempfile::tempdir().unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", source)
            .file_with_content("/target", old)
            .build(),
    );
    vfs.schedule(FaultRule::corrupt_staged_byte(0).on_path(&vp("/target")));
    let engine = open_engine(vfs.clone(), &dir.path().join("queue"));
    let job = engine
        .submit(verified(
            JobRequest::MoveTo {
                source: vp("/source"),
                target: vp("/target"),
            },
            ConflictPolicy::Overwrite,
        ))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert_eq!(vfs.call_count(OpKind::StashUndoBackup), 0);
    assert!(engine.undo_facts(job).unwrap().effects().is_empty());
    expect_bytes(&*vfs, "/source", source);
    expect_bytes(&*vfs, "/target", old);
}

#[test]
fn successful_verified_overwrite_takes_a_backup_after_readback() {
    let old = b"original occupant";
    let source = b"new contents";
    let dir = tempfile::tempdir().unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", source)
            .file_with_content("/target", old)
            .build(),
    );
    let (rule, gate) = FaultRule::hang(OpKind::StagedReadback);
    vfs.schedule(rule.on_path(&vp("/target")));
    let engine = open_engine(vfs.clone(), &dir.path().join("queue"));
    let job = engine
        .submit(verified(copy(), ConflictPolicy::Overwrite))
        .unwrap();
    let entered = gate.wait_until_entered(std::time::Duration::from_secs(5));
    let backups_before_readback = vfs.call_count(OpKind::StashUndoBackup);
    let occupant_before_readback = vfs
        .read(&vp("/target"))
        .and_then(|mut reader| reader.read_to_end());
    gate.release();
    assert!(entered);
    assert_eq!(backups_before_readback, 0);
    assert_eq!(occupant_before_readback.unwrap(), old);
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(
        vfs.call_count(OpKind::StashUndoBackup),
        ["/target"].len() as u64
    );
    assert!(matches!(
        engine.undo_facts(job).unwrap().effects(),
        [quickthorn_ops::UndoEffect::Replaced { .. }]
    ));
    expect_bytes(&*vfs, "/target", source);
}

#[test]
fn unreadable_staging_does_not_publish() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", b"copy payload")
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::StagedReadback,
            VfsError::AccessDenied {
                path: "/target".into(),
            },
        )
        .on_path(&vp("/target")),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let job = engine
        .submit(verified(copy(), ConflictPolicy::Fail))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert!(matches!(
        &engine.failures(job, 0, 1).unwrap().failures[0].error,
        VfsError::VerifyUnreadable { path, .. } if path == "/target"
    ));
    assert!(matches!(
        vfs.metadata(&vp("/target")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(vfs.in_flight_writes(), 0);
}

#[test]
fn ask_retry_reopens_source_and_publishes_a_fresh_attempt() {
    let source = b"copy payload";
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", source)
            .build(),
    );
    vfs.schedule(FaultRule::corrupt_staged_byte(1).on_path(&vp("/target")));
    let engine = Engine::new(vfs.clone(), |_| {});
    let job = engine
        .submit(verified(copy(), ConflictPolicy::Fail).with_error_policy(ErrorPolicy::Ask))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::AwaitingDecision));
    let parked = engine.job(job).unwrap().parked_failure.unwrap();
    assert!(parked.reason.contains("does not match the original"));
    assert!(vfs.metadata(&vp("/target")).is_err());
    engine
        .resolve_failure_observed(job, FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(
        vfs.call_count(OpKind::Read),
        ["first attempt", "retry"].len() as u64
    );
    assert_eq!(
        vfs.staged_readback_bytes(),
        (source.len() * ["first attempt", "retry"].len()) as u64
    );
    expect_bytes(&*vfs, "/target", source);
}

#[test]
fn cross_mount_mismatch_keeps_source_and_rename_moves_do_not_read_back() {
    let bytes = b"move payload";
    let src = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", bytes)
            .with_staged_readback(false)
            .build(),
    );
    let dst = Arc::new(FakeVfs::builder().build());
    dst.schedule(FaultRule::corrupt_staged_byte(1).on_path(&vp("/target")));
    let mut mounts = MountTable::new();
    mounts.mount(vp("/src"), src.clone());
    mounts.mount(vp("/dst"), dst.clone());
    let engine = Engine::new(Arc::new(MountedProvider::new(mounts)), |_| {});
    let refused = engine.submit(verified(
        JobRequest::CopyTo {
            source: vp("/src/source"),
            target: vp("/src/no-readback"),
        },
        ConflictPolicy::Fail,
    ));
    assert!(matches!(
        refused,
        Err(quickthorn_ops::OpsError::VerifyUnavailable { .. })
    ));
    let id = engine
        .submit(verified(
            JobRequest::MoveTo {
                source: vp("/src/source"),
                target: vp("/dst/target"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    expect_bytes(&*src, "/source", bytes);
    assert!(dst.metadata(&vp("/target")).is_err());
    assert!(matches!(
        &engine.failures(id, 0, 1).unwrap().failures[0].error,
        VfsError::VerifyMismatch { .. }
    ));

    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", bytes)
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(verified(
            JobRequest::MoveTo {
                source: vp("/source"),
                target: vp("/target"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(vfs.call_count(OpKind::StagedReadback), 0);
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(engine.job(id).unwrap().verified_files, 0);
    assert!(vfs.metadata(&vp("/source")).is_err());
    expect_bytes(&*vfs, "/target", bytes);
}

#[test]
fn filtered_cross_mount_move_deletes_the_source_of_each_successful_copy() {
    let first = b"first file";
    let second = b"second file";
    let src = Arc::new(
        FakeVfs::builder()
            .file_with_content("/first.rs", first)
            .file_with_content("/second.rs", second)
            .build(),
    );
    let dst = Arc::new(FakeVfs::builder().build());
    dst.schedule(FaultRule::corrupt_staged_byte(0).on_path(&vp("/first.rs")));
    let mut mounts = MountTable::new();
    mounts.mount(vp("/src"), src.clone());
    mounts.mount(vp("/dst"), dst.clone());
    let engine = Engine::new(Arc::new(MountedProvider::new(mounts)), |_| {});
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/src/first.rs"), vp("/src/second.rs")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            )
            .with_transfer_options(TransferOptions {
                verify: true,
                filter: Some(quickthorn_ops::TransferFilter {
                    include: vec!["*.rs".into()],
                    ..quickthorn_ops::TransferFilter::default()
                }),
                ..TransferOptions::default()
            }),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    expect_bytes(&*src, "/first.rs", first);
    assert!(matches!(
        dst.metadata(&vp("/first.rs")),
        Err(VfsError::NotFound { .. })
    ));
    expect_bytes(&*dst, "/second.rs", second);
    assert!(matches!(
        src.metadata(&vp("/second.rs")),
        Err(VfsError::NotFound { .. })
    ));
}

struct ObserveFastCopy {
    local: LocalProvider,
    calls: AtomicUsize,
}

impl VfsProvider for ObserveFastCopy {
    fn capabilities(&self) -> Capabilities {
        self.local.capabilities()
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.local.metadata(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.local.read(path)
    }

    fn write(&self, path: &VPath, options: WriteOptions) -> quickthorn_vfs::Result<WriteHandle> {
        self.local.write(path, options)
    }

    fn fast_copy(
        &self,
        source: &VPath,
        target: &VPath,
        options: FastCopyOptions,
        progress: &mut dyn FnMut(FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<FastCopyReport> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.local.fast_copy(source, target, options, progress)
    }
}

#[test]
fn a_verified_copy_bypasses_the_fast_copy_hook_on_local() {
    let bytes = b"copy payload";
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source"), bytes).unwrap();
    let vfs = Arc::new(ObserveFastCopy {
        local: LocalProvider::new(dir.path().to_path_buf()),
        calls: AtomicUsize::new(0),
    });
    assert!(vfs.capabilities().fast_copy);
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(verified(copy(), ConflictPolicy::Fail))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(vfs.calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        engine.job(id).unwrap().verified_files,
        ["/target"].len() as u64
    );
    expect_bytes(&*vfs, "/target", bytes);
}

#[test]
fn review_33_verified_overwrite_move_renames_a_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .symlink("/source", Some(quickthorn_vfs::TargetKind::File))
            .file_with_content("/target", b"occupant")
            .build(),
    );
    let before = vfs.metadata(&vp("/source")).unwrap().file_type;
    let engine = open_engine(vfs.clone(), &dir.path().join("queue"));
    let job = engine
        .submit(verified(
            JobRequest::MoveTo {
                source: vp("/source"),
                target: vp("/target"),
            },
            ConflictPolicy::Overwrite,
        ))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(vfs.metadata(&vp("/target")).unwrap().file_type, before);
    assert!(vfs.metadata(&vp("/source")).is_err());
    assert_eq!(engine.job(job).unwrap().verified_files, 0);
}

#[test]
fn review_33_rename_retry_reuses_the_original_alternative_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", b"copy payload")
            .file_with_content("/target", b"occupant")
            .file_with_content("/target (2)", b"earlier candidate")
            .build(),
    );
    let alternate = vp("/target (3)");
    vfs.schedule(FaultRule::corrupt_staged_byte(0).on_path(&alternate));
    let engine = open_engine(vfs.clone(), &queue);
    let job = engine
        .submit(verified(copy(), ConflictPolicy::Rename).with_error_policy(ErrorPolicy::Ask))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::AwaitingDecision));
    drop(engine);
    vfs.delete(&vp("/target (2)"), quickthorn_vfs::DeleteMode::Single)
        .unwrap();

    let engine = open_engine(vfs.clone(), &queue);
    engine
        .resolve_failure_observed(job, FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/target (2)")).is_err());
    expect_bytes(&*vfs, "/target (3)", b"copy payload");
    expect_bytes(&*vfs, "/target", b"occupant");
}

#[test]
fn review_32_empty_directory_guard_refuses_a_proven_file() {
    use quickthorn_vfs::{DeleteMode, UndoBackupTag};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), b"keep").unwrap();
    let local = LocalProvider::new(dir.path().to_path_buf());
    let fake = FakeVfs::builder()
        .file_with_content("/file", b"keep")
        .build();
    let path = vp("/file");
    for provider in [&fake as &dyn VfsProvider, &local] {
        if !provider.capabilities().strong_mutation_proof {
            continue; // macOS gives no proof to refuse
        }
        let proof = provider.capture_mutation_proof(&path).unwrap();
        let tag = UndoBackupTag::new("empty-directory-guard").unwrap();
        assert!(provider
            .delete_if_proof_matches(&path, DeleteMode::EmptyDirectory, &proof, &tag)
            .is_err());
        expect_bytes(provider, "/file", b"keep");
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn review_33_verified_overwrite_preserves_the_native_symlink_referent() {
    let dir = tempfile::tempdir().unwrap();
    let referent = dir.path().join("referent");
    let source = dir.path().join("source");
    let target = dir.path().join("target");
    std::fs::write(&referent, b"referent").unwrap();
    std::fs::write(&target, b"occupant").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&referent, &source).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&referent, &source).unwrap();
    let link_target = std::fs::read_link(&source).unwrap();

    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let identity = quickthorn_ops::ProviderIdentity::new(provider.stable_undo_identity().unwrap());
    let engine = Engine::open_with_provider_identity(
        provider,
        identity,
        quickthorn_ops::Journal::open(dir.path().join("queue")).unwrap(),
        |_| {},
    )
    .unwrap();
    let job = engine
        .submit(verified(
            JobRequest::MoveTo {
                source: vp("/source"),
                target: vp("/target"),
            },
            ConflictPolicy::Overwrite,
        ))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(std::fs::read_link(&target).unwrap(), link_target);
    assert_eq!(std::fs::read(&referent).unwrap(), b"referent");
    assert!(std::fs::symlink_metadata(&source).is_err());
    assert_eq!(engine.job(job).unwrap().verified_files, 0);
}

#[test]
fn review2_c_sftp_verified_and_filtered_moves_rename_files() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer};

    let payload = b"remote content";
    let server = FixtureServer::start(&[
        ("verify.keep", FixtureNode::File(payload)),
        ("filter.keep", FixtureNode::File(payload)),
    ]);
    let vfs = Arc::new(server.connect_provider());
    let dir = tempfile::tempdir().unwrap();
    let engine = open_engine(vfs.clone(), &dir.path().join("queue"));
    for (source, verify, filter) in [
        ("/verify.keep", true, None),
        (
            "/filter.keep",
            false,
            Some(quickthorn_ops::TransferFilter {
                include: vec!["*.keep".into()],
                ..Default::default()
            }),
        ),
    ] {
        let target = format!("{source}.moved");
        let job = engine
            .submit(
                JobSpec::new(
                    JobRequest::MoveTo {
                        source: vp(source),
                        target: vp(&target),
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Continue)
                .with_transfer_options(TransferOptions {
                    verify,
                    filter,
                    ..Default::default()
                }),
            )
            .unwrap();
        assert_eq!(engine.wait(job), Some(JobState::Completed), "{source}");
        expect_bytes(&*vfs, &target, payload);
        assert!(matches!(
            vfs.metadata(&vp(source)),
            Err(VfsError::NotFound { .. })
        ));
        assert_eq!(engine.job(job).unwrap().verified_files, 0);
    }
    assert!(vfs.capabilities().metadata_no_follow);
}

#[test]
fn review2_e_verified_link_overwrite_undo_restores_occupant(
) -> Result<(), Box<dyn std::error::Error>> {
    review2_symlink_overwrite(false)
}

#[test]
fn review2_e_verified_link_cross_device_refusal_restores_occupant(
) -> Result<(), Box<dyn std::error::Error>> {
    review2_symlink_overwrite(true)
}

fn review2_symlink_overwrite(cross_device: bool) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let source = vp("/source");
    let target = vp("/target");
    let occupant = b"original occupant";
    let vfs = Arc::new(
        FakeVfs::builder()
            .symlink("/source", Some(quickthorn_vfs::TargetKind::File))
            .file_with_content("/target", occupant)
            .build(),
    );
    let source_kind = vfs.metadata(&source)?.file_type;
    if cross_device {
        vfs.schedule(
            FaultRule::fail(
                OpKind::Rename,
                VfsError::CrossDevice {
                    from: source.display(),
                    to: target.display(),
                },
            )
            .on_path(&source),
        );
    }
    let engine = open_engine(vfs.clone(), &dir.path().join("queue"));
    let job = engine.submit(
        verified(
            JobRequest::MoveTo {
                source: source.clone(),
                target: target.clone(),
            },
            ConflictPolicy::Overwrite,
        )
        .with_error_policy(ErrorPolicy::Continue),
    )?;
    if cross_device {
        assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    } else {
        assert_eq!(engine.wait(job), Some(JobState::Completed));
        assert!(vfs.metadata_no_follow(&target)?.is_symlink());
        let undo = engine.submit_undo()?;
        assert_eq!(engine.wait(undo), Some(JobState::Completed));
    }
    expect_bytes(&*vfs, "/target", occupant);
    assert_eq!(vfs.metadata(&source)?.file_type, source_kind);
    assert_eq!(
        vfs.call_count(OpKind::StashUndoBackup),
        [target].len() as u64
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn review2_e_ntfs_verified_link_overwrite_can_be_undone() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let target = dir.path().join("target");
    let referent = dir.path().join("referent");
    let occupant = b"original occupant";
    std::fs::write(&referent, b"referent").unwrap();
    std::fs::write(&target, occupant).unwrap();
    std::os::windows::fs::symlink_file(&referent, &source).unwrap();

    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let identity = quickthorn_ops::ProviderIdentity::new(provider.stable_undo_identity().unwrap());
    let engine = Engine::open_with_provider_identity(
        provider,
        identity,
        quickthorn_ops::Journal::open(dir.path().join("queue")).unwrap(),
        |_| {},
    )
    .unwrap();
    let job = engine
        .submit(verified(
            JobRequest::MoveTo {
                source: vp("/source"),
                target: vp("/target"),
            },
            ConflictPolicy::Overwrite,
        ))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(std::fs::read_link(&target).unwrap(), referent);

    let undo = engine.submit_undo().unwrap();
    assert_eq!(engine.wait(undo), Some(JobState::Completed));
    assert_eq!(std::fs::read_link(&source).unwrap(), referent);
    assert_eq!(std::fs::read(&target).unwrap(), occupant);
}

#[test]
fn review3_plain_delete_of_a_populated_folder_still_parks_under_ask() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/folder")
            .file_with_content("/folder/child", b"keep")
            .file_with_content("/later", b"later")
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::Delete {
                    targets: vec![vp("/folder"), vp("/later")],
                    recursive: false,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::AwaitingDecision));
    expect_bytes(&*vfs, "/folder/child", b"keep");
    expect_bytes(&*vfs, "/later", b"later");
}

// Final review: a failed check on an earlier file must not turn a later,
// verified overwrite move into a copy that keeps its source.
#[test]
fn final_review_later_verified_overwrite_move_deletes_its_source_after_an_earlier_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .file_with_content("/src/a", b"first payload")
            .file_with_content("/src/b", b"second payload")
            .file_with_content("/dst/a", b"first occupant")
            .file_with_content("/dst/b", b"second occupant")
            .build(),
    );
    vfs.schedule(FaultRule::corrupt_staged_byte(0).on_path(&vp("/dst/a")));
    let engine = open_engine(vfs.clone(), &dir.path().join("queue"));
    let job = engine
        .submit(
            verified(
                JobRequest::Move {
                    sources: vec![vp("/src/a"), vp("/src/b")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Overwrite,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    expect_bytes(&*vfs, "/src/a", b"first payload");
    expect_bytes(&*vfs, "/dst/a", b"first occupant");
    expect_bytes(&*vfs, "/dst/b", b"second payload");
    assert!(matches!(
        vfs.metadata(&vp("/src/b")),
        Err(VfsError::NotFound { .. })
    ));
}

// Final review round 2: the same holds for verified files moved to free names
// across a volume boundary, where the rename's cross-device refusal expands
// each file into its own copy and delete.
#[test]
fn final_review_r2_later_cross_device_verified_move_deletes_its_source_after_an_earlier_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .file_with_content("/src/a", b"first payload")
            .file_with_content("/src/b", b"second payload")
            .build(),
    );
    for name in ["/src/a", "/src/b"] {
        vfs.schedule(
            FaultRule::fail(
                OpKind::Rename,
                VfsError::CrossDevice {
                    from: name.to_owned(),
                    to: name.replace("/src", "/dst"),
                },
            )
            .on_path(&vp(name)),
        );
    }
    vfs.schedule(FaultRule::corrupt_staged_byte(0).on_path(&vp("/dst/a")));
    let engine = open_engine(vfs.clone(), &dir.path().join("queue"));
    let job = engine
        .submit(
            verified(
                JobRequest::Move {
                    sources: vec![vp("/src/a"), vp("/src/b")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    expect_bytes(&*vfs, "/src/a", b"first payload");
    assert!(matches!(
        vfs.metadata(&vp("/dst/a")),
        Err(VfsError::NotFound { .. })
    ));
    expect_bytes(&*vfs, "/dst/b", b"second payload");
    assert!(matches!(
        vfs.metadata(&vp("/src/b")),
        Err(VfsError::NotFound { .. })
    ));
}
