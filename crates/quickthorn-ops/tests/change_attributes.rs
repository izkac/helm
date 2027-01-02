//! Task 2.1: `JobRequest::ChangeAttributes` — tri-state patch, optional
//! recursion without following symlinks, cancellation, unsupported provider
//! errors, unavailable-undo barrier, and journal persistence.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{
    run_plan, ConflictPolicy, Control, Engine, EngineUndoStatus, ErrorPolicy, FailureDecision,
    ItemAction, ItemContext, JobRequest, JobSpec, JobState, Journal, OpsError, ProviderIdentity,
    RouteSummary, UndoOrigin, UndoSubmitError, WorkUnit,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{SetAttributesRequest, TargetKind, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn durable_engine(vfs: &Arc<FakeVfs>, journal: Journal) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:change-attrs"),
        journal,
        |_| {},
    )
    .expect("open durable engine")
}

fn read_all(vfs: &FakeVfs, path: &VPath) -> Vec<u8> {
    let mut reader = vfs.read(path).expect("read file");
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = reader.read(&mut buf).expect("read chunk");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

#[test]
fn change_attributes_request_names_itself_and_refuses_empty_targets() {
    let req = JobRequest::ChangeAttributes {
        targets: vec![vp("/a.txt")],
        recursive: false,
        attributes: SetAttributesRequest {
            mtime: Some(1_700_000_000),
            ..SetAttributesRequest::default()
        },
    };
    assert_eq!(req.verb(), "change-attributes");

    let vfs = FakeVfs::builder()
        .file_with_content("/a.txt", b"hello")
        .build();
    let err = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::ChangeAttributes {
                targets: Vec::new(),
                recursive: false,
                attributes: SetAttributesRequest {
                    mtime: Some(1_700_000_000),
                    ..SetAttributesRequest::default()
                },
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect_err("empty targets must be refused");
    assert!(matches!(err, OpsError::InvalidRequest { .. }));
}

#[test]
fn updating_mtime_preserves_other_attributes_and_contents() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/doc.txt", b"important bytes")
            .build(),
    );
    let target = vp("/doc.txt");
    vfs.set_attributes(
        &target,
        &SetAttributesRequest {
            mtime: Some(1_600_000_000),
            atime: Some(1_600_000_111),
            read_only: Some(true),
            hidden: Some(true),
            archive: Some(true),
            posix_mode: Some(0o640),
        },
    )
    .expect("seed initial attributes");

    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let job = engine
        .submit(JobSpec::new(
            JobRequest::ChangeAttributes {
                targets: vec![target.clone()],
                recursive: false,
                attributes: SetAttributesRequest {
                    mtime: Some(1_750_000_000),
                    ..SetAttributesRequest::default()
                },
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit change-attributes");

    assert_eq!(engine.wait(job), Some(JobState::Completed));

    let attrs = vfs.attributes_of(&target).expect("attributes after job");
    assert_eq!(attrs.mtime, Some(1_750_000_000));
    assert_eq!(attrs.atime, Some(1_600_000_111), "atime must be untouched");
    assert!(attrs.read_only, "read_only must be untouched");
    assert!(attrs.hidden, "hidden must be untouched");
    assert!(attrs.archive, "archive must be untouched");
    assert_eq!(
        attrs.posix_mode,
        Some(0o640),
        "posix_mode must be untouched"
    );
    assert_eq!(read_all(&vfs, &target), b"important bytes");

    let obs = engine.observation(job).expect("observation");
    assert_eq!(obs.unit, WorkUnit::Items);
    assert!(
        matches!(
            &obs.route,
            RouteSummary::Modify { targets }
                if targets.count == 1 && targets.representative == "/doc.txt"
        ),
        "ChangeAttributes observation route must be RouteSummary::Modify, got {:?}",
        obs.route
    );
    let summary = engine.job(job).expect("summary");
    assert_eq!(summary.progress.items_total, 1);
    assert_eq!(summary.progress.items_done, 1);
}

#[test]
fn recursive_change_attributes_walks_nested_dirs_and_never_follows_symlinks() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .file_with_content("/tree/root.txt", b"r")
            .dir("/tree/sub")
            .file_with_content("/tree/sub/nested.txt", b"n")
            .dir("/tree/sub/deep")
            .file_with_content("/tree/sub/deep/leaf.txt", b"l")
            .symlink("/tree/link-to-outside", Some(TargetKind::Dir))
            .dir("/tree/unreadable")
            .file_with_content("/tree/unreadable/secret.txt", b"x")
            .dir("/outside")
            .file_with_content("/outside/keep.txt", b"untouched")
            .build(),
    );
    // Make /tree/unreadable fail listing so scan records a ScanError while still
    // updating every readable sibling and descendant.
    vfs.schedule(
        FaultRule::fail(
            OpKind::List,
            VfsError::AccessDenied {
                path: "/tree/unreadable".to_owned(),
            },
        )
        .on_path(&vp("/tree/unreadable")),
    );

    let patch = SetAttributesRequest {
        mtime: Some(1_710_000_000),
        read_only: Some(true),
        ..SetAttributesRequest::default()
    };
    let spec = JobSpec::new(
        JobRequest::ChangeAttributes {
            targets: vec![vp("/tree")],
            recursive: true,
            attributes: patch,
        },
        ConflictPolicy::Fail,
    );

    let plan = quickthorn_ops::scan(&*vfs, &spec).expect("scan recursive change-attributes");
    assert_eq!(plan.scan_errors().len(), 1);
    assert_eq!(plan.scan_errors()[0].path, vp("/tree/unreadable"));
    assert!(
        plan.items()
            .iter()
            .all(|item| item.action() == ItemAction::SetAttributes),
        "all planned items must be SetAttributes"
    );
    assert!(
        plan.items()
            .iter()
            .all(|item| !item.target().display().starts_with("/outside")),
        "recursive walk must never descend through directory symlinks"
    );

    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let job = engine.submit(spec).expect("submit recursive job");
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));

    for expected in [
        "/tree",
        "/tree/root.txt",
        "/tree/sub",
        "/tree/sub/nested.txt",
        "/tree/sub/deep",
        "/tree/sub/deep/leaf.txt",
        "/tree/unreadable",
    ] {
        let attrs = vfs.attributes_of(&vp(expected)).expect("attrs");
        assert_eq!(attrs.mtime, Some(1_710_000_000), "{expected} mtime");
        assert!(attrs.read_only, "{expected} read_only");
    }

    // Outside directory and its file remain completely untouched.
    let outside_attrs = vfs
        .attributes_of(&vp("/outside/keep.txt"))
        .expect("outside");
    assert_eq!(outside_attrs.mtime, None);
    assert!(!outside_attrs.read_only);
}

#[test]
fn cancelling_mid_batch_halts_remaining_items_cleanly() {
    let vfs = FakeVfs::builder()
        .file_with_content("/a.txt", b"a")
        .file_with_content("/b.txt", b"b")
        .file_with_content("/c.txt", b"c")
        .build();
    let patch = SetAttributesRequest {
        mtime: Some(1_720_000_000),
        ..SetAttributesRequest::default()
    };
    let spec = JobSpec::new(
        JobRequest::ChangeAttributes {
            targets: vec![vp("/a.txt"), vp("/b.txt"), vp("/c.txt")],
            recursive: false,
            attributes: patch,
        },
        ConflictPolicy::Fail,
    );
    let plan = quickthorn_ops::scan(&vfs, &spec).expect("scan");
    assert_eq!(plan.item_count(), 3);

    // Run item 1, then cancel before item 2 via Control checked inside execute.
    let trash = FakeTrash::new();
    let control = Control::default();
    let first_only = &plan.items()[..1];
    let ctx = ItemContext {
        provider: &vfs,
        policy: ConflictPolicy::Fail,
        control: control.clone(),
        progress: None,
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
        overwrite_backup: None,
    };
    let report = run_plan(first_only, &ctx);
    assert_eq!(report.done, 1);

    control.cancel();
    let rest_report = run_plan(&plan.items()[1..], &ctx);
    assert_eq!(rest_report.done, 0);
    assert!(rest_report.failures.is_empty());

    assert_eq!(
        vfs.attributes_of(&vp("/a.txt")).expect("a").mtime,
        Some(1_720_000_000)
    );
    assert_eq!(vfs.attributes_of(&vp("/b.txt")).expect("b").mtime, None);
    assert_eq!(vfs.attributes_of(&vp("/c.txt")).expect("c").mtime, None);
}

#[test]
fn unsupported_provider_records_per_item_unsupported_and_leaves_target_intact() {
    // Provider that supports mtime and Windows attrs, but NOT posix_mode (e.g. Windows).
    let win_vfs = Arc::new(
        FakeVfs::builder()
            .with_set_posix_mode(false)
            .file_with_content("/file.txt", b"keep")
            .build(),
    );
    let engine = Engine::new(Arc::clone(&win_vfs) as Arc<_>, |_| {});
    let job = engine
        .submit(JobSpec::new(
            JobRequest::ChangeAttributes {
                targets: vec![vp("/file.txt")],
                recursive: false,
                attributes: SetAttributesRequest {
                    mtime: Some(1_730_000_000),
                    posix_mode: Some(0o755),
                    ..SetAttributesRequest::default()
                },
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));

    let failures = engine.failures(job, 0, 10).expect("failures");
    assert_eq!(failures.failures.len(), 1);
    assert!(
        matches!(failures.failures[0].error, VfsError::Unsupported { .. }),
        "expected Unsupported, got {:?}",
        failures.failures[0].error
    );
    assert_eq!(
        win_vfs
            .attributes_of(&vp("/file.txt"))
            .expect("attrs")
            .mtime,
        None,
        "mtime must not be partially mutated when posix_mode is unsupported"
    );

    // Provider supporting no attribute writes at all (e.g. archive).
    let archive_vfs = Arc::new(
        FakeVfs::builder()
            .with_set_mtime(false)
            .with_set_windows_attrs(false)
            .with_set_posix_mode(false)
            .file_with_content("/member.txt", b"archived")
            .build(),
    );
    let archive_engine = Engine::new(Arc::clone(&archive_vfs) as Arc<_>, |_| {});
    let archive_job = archive_engine
        .submit(
            JobSpec::new(
                JobRequest::ChangeAttributes {
                    targets: vec![vp("/member.txt")],
                    recursive: false,
                    attributes: SetAttributesRequest {
                        mtime: Some(1_730_000_000),
                        ..SetAttributesRequest::default()
                    },
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(quickthorn_ops::ErrorPolicy::Stop),
        )
        .expect("submit archive job");
    assert_eq!(archive_engine.wait(archive_job), Some(JobState::Failed));
    let archive_failures = archive_engine
        .failures(archive_job, 0, 10)
        .expect("failures");
    assert_eq!(archive_failures.failures.len(), 1);
    assert!(matches!(
        archive_failures.failures[0].error,
        VfsError::Unsupported { .. }
    ));
    assert_eq!(read_all(&archive_vfs, &vp("/member.txt")), b"archived");
}

#[test]
fn change_attributes_records_unavailable_undo_barrier_and_survives_journal_replay() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());

    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));

    // First create a file so the undo slot is Ready.
    let create_job = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/created.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit create");
    assert_eq!(engine.wait(create_job), Some(JobState::Completed));
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));

    // Now run ChangeAttributes on that file — must replace the ready slot with an unavailable barrier.
    let attr_job = engine
        .submit(JobSpec::new(
            JobRequest::ChangeAttributes {
                targets: vec![vp("/created.txt")],
                recursive: false,
                attributes: SetAttributesRequest {
                    mtime: Some(1_740_000_000),
                    hidden: Some(true),
                    ..SetAttributesRequest::default()
                },
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit change-attributes");
    assert_eq!(engine.wait(attr_job), Some(JobState::Completed));

    let EngineUndoStatus::Unavailable(descriptor) = engine.undo_status() else {
        panic!(
            "expected Unavailable undo barrier, got {:?}",
            engine.undo_status()
        );
    };
    assert_eq!(descriptor.source_job_id(), attr_job);
    assert_eq!(descriptor.origin(), UndoOrigin::ChangeAttributes);
    assert_eq!(descriptor.origin().operation_label(), "change-attributes");
    assert!(!descriptor.reason().is_empty());

    let undo_err = engine
        .submit_undo()
        .expect_err("undo must fail closed after ChangeAttributes");
    assert!(matches!(
        undo_err,
        OpsError::Undo(UndoSubmitError::Unavailable { .. })
    ));
    drop(engine);

    // Reopen from journal and verify both the job record and the undo barrier survive.
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
    let recovered_attr_job = recovered
        .jobs
        .iter()
        .find(|j| j.id == attr_job)
        .expect("recovered ChangeAttributes job");
    assert_eq!(recovered_attr_job.state, JobState::Completed);
    assert_eq!(
        recovered_attr_job.request,
        JobRequest::ChangeAttributes {
            targets: vec![vp("/created.txt")],
            recursive: false,
            attributes: SetAttributesRequest {
                mtime: Some(1_740_000_000),
                hidden: Some(true),
                ..SetAttributesRequest::default()
            },
        }
    );
    assert_eq!(recovered_attr_job.items.len(), 1);
    assert_eq!(
        recovered_attr_job.items[0].action(),
        ItemAction::SetAttributes
    );
    assert_eq!(
        recovered_attr_job.items[0].attributes(),
        Some(SetAttributesRequest {
            mtime: Some(1_740_000_000),
            hidden: Some(true),
            ..SetAttributesRequest::default()
        })
    );

    let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
    let EngineUndoStatus::Unavailable(reopened_desc) = reopened.undo_status() else {
        panic!(
            "expected Unavailable after restart, got {:?}",
            reopened.undo_status()
        );
    };
    assert_eq!(reopened_desc.source_job_id(), attr_job);
    assert_eq!(reopened_desc.origin(), UndoOrigin::ChangeAttributes);
}

#[test]
fn pre_mutation_change_attributes_refusal_preserves_prior_ready_undo_slot() {
    for error_policy in [ErrorPolicy::Ask, ErrorPolicy::Continue] {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal_path = dir.path().join("queue.jsonl");
        let vfs = Arc::new(FakeVfs::builder().with_set_mtime(false).dir("/").build());
        let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));

        // 1. Run an undoable CreateFile job and confirm Undo is Ready.
        let create_job = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/created.txt"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit create");
        assert_eq!(engine.wait(create_job), Some(JobState::Completed));
        let EngineUndoStatus::Ready(before_desc) = engine.undo_status() else {
            panic!(
                "expected Ready undo after CreateFile, got {:?}",
                engine.undo_status()
            );
        };
        assert_eq!(before_desc.source_job_id(), create_job);

        // 2. Run ChangeAttributes against a provider that refuses mtime with Unsupported
        //    before mutating anything.
        let attr_job = engine
            .submit(
                JobSpec::new(
                    JobRequest::ChangeAttributes {
                        targets: vec![vp("/created.txt")],
                        recursive: false,
                        attributes: SetAttributesRequest {
                            mtime: Some(1_750_000_000),
                            ..SetAttributesRequest::default()
                        },
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(error_policy),
            )
            .expect("submit change-attributes");

        if error_policy == ErrorPolicy::Ask {
            assert_eq!(engine.wait(attr_job), Some(JobState::AwaitingDecision));
            let observed = engine.job(attr_job).expect("parked job");
            engine
                .resolve_failure_observed(
                    attr_job,
                    FailureDecision::Skip,
                    Some(observed.generation),
                )
                .expect("skip unsupported failure");
        }
        assert_eq!(engine.wait(attr_job), Some(JobState::CompletedWithErrors));

        let failures = engine.failures(attr_job, 0, 10).expect("failures");
        assert_eq!(failures.failures.len(), 1);
        if error_policy == ErrorPolicy::Continue {
            assert!(matches!(
                failures.failures[0].error,
                VfsError::Unsupported { .. }
            ));
        } else {
            assert!(
                failures.failures[0]
                    .error
                    .to_string()
                    .to_lowercase()
                    .contains("does not support"),
                "expected unsupported failure reason, got {:?}",
                failures.failures[0].error
            );
        }

        // 3. Prior job's Undo slot must remain Ready and still undo cleanly.
        let EngineUndoStatus::Ready(after_desc) = engine.undo_status() else {
            panic!(
                "pre-mutation ChangeAttributes refusal ({error_policy:?}) must NOT clobber prior Ready undo, got {:?}",
                engine.undo_status()
            );
        };
        assert_eq!(after_desc.source_job_id(), create_job);

        let undo_job = engine.submit_undo().expect("undo CreateFile");
        assert_eq!(engine.wait(undo_job), Some(JobState::Completed));
        assert!(vfs.metadata(&vp("/created.txt")).is_err());
    }
}

#[test]
fn runtime_access_denied_change_attributes_installs_undo_barrier() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().dir("/").build());
    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));

    let create_job = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/created.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit create");
    assert_eq!(engine.wait(create_job), Some(JobState::Completed));
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));

    // Simulate a runtime AccessDenied from set_attributes (which on LocalProvider
    // can occur after an earlier field in a multi-field patch already landed).
    vfs.schedule(
        FaultRule::fail(
            OpKind::SetAttributes,
            VfsError::AccessDenied {
                path: "/created.txt".to_owned(),
            },
        )
        .on_path(&vp("/created.txt")),
    );

    let attr_job = engine
        .submit(
            JobSpec::new(
                JobRequest::ChangeAttributes {
                    targets: vec![vp("/created.txt")],
                    recursive: false,
                    attributes: SetAttributesRequest {
                        mtime: Some(1_750_000_000),
                        posix_mode: Some(0o644),
                        ..SetAttributesRequest::default()
                    },
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .expect("submit change-attributes");
    assert_eq!(engine.wait(attr_job), Some(JobState::CompletedWithErrors));

    let EngineUndoStatus::Unavailable(descriptor) = engine.undo_status() else {
        panic!(
            "runtime AccessDenied during ChangeAttributes must install an Unavailable undo barrier, got {:?}",
            engine.undo_status()
        );
    };
    assert_eq!(descriptor.source_job_id(), attr_job);
    assert_eq!(descriptor.origin(), UndoOrigin::ChangeAttributes);
}
