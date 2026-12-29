use std::sync::Arc;

use crate::parallel_support::vp as path;
use quickthorn_ops::{
    ConflictPolicy, Engine, JobRequest, JobSpec, OpsError, TransferFilter, TransferOptions,
};
use quickthorn_testkit::FakeVfs;

fn copy() -> JobRequest {
    JobRequest::Copy {
        sources: vec![path("/src/file")],
        destination: path("/dst"),
    }
}

fn engine(readback: bool) -> Engine {
    Engine::new(
        Arc::new(
            FakeVfs::builder()
                .with_staged_readback(readback)
                .file_with_content("/src/file", b"bytes")
                .dir("/dst")
                .build(),
        ),
        |_| {},
    )
}

#[test]
fn invalid_filter_does_not_create_a_job() {
    let engine = engine(true);
    for (patterns, index) in [
        (vec!["a/b".into()], 0),
        (vec![" ".into()], 0),
        (vec!["a;b".into()], 0),
        (vec!["é".repeat(128)], 0),
        (
            vec!["*".into(); quickthorn_api::FIND_MAX_EXCLUDE_PATTERNS + 1],
            quickthorn_api::FIND_MAX_EXCLUDE_PATTERNS,
        ),
    ] {
        let spec =
            JobSpec::new(copy(), ConflictPolicy::Ask).with_transfer_options(TransferOptions {
                filter: Some(TransferFilter {
                    exclude_folders: patterns,
                    ..TransferFilter::default()
                }),
                ..TransferOptions::default()
            });
        let err = engine.submit(spec).unwrap_err();
        assert!(
            matches!(err, OpsError::InvalidTransferPattern { field: "exclude_folders", index: actual, .. } if actual == index)
        );
        assert!(err
            .to_string()
            .contains(&format!("exclude_folders[{index}]")));
        assert!(engine.jobs().is_empty());
    }
}

#[test]
fn speed_range_is_checked_before_deferred_acceptance() {
    let engine = engine(true);
    let min = 64 * 1024;
    let max = 100 * 1024 * 1024 * 1024;
    for rate in [min - 1, max + 1] {
        let spec =
            JobSpec::new(copy(), ConflictPolicy::Ask).with_transfer_options(TransferOptions {
                speed_limit: Some(rate),
                ..TransferOptions::default()
            });
        assert!(matches!(
            engine.submit_deferred(spec),
            Err(OpsError::InvalidTransferSpeedLimit { limit }) if limit == rate
        ));
        assert!(engine.jobs().is_empty());
    }
    for rate in [min, max] {
        let spec =
            JobSpec::new(copy(), ConflictPolicy::Ask).with_transfer_options(TransferOptions {
                speed_limit: Some(rate),
                ..TransferOptions::default()
            });
        assert!(engine.prepare_deferred_submission(spec).is_ok());
    }
}

#[test]
fn verify_refusal_names_the_destination_of_each_request_form() {
    let engine = engine(false);
    let dir = path("/dst");
    let file = path("/dst/target");
    let source = path("/src/file");
    let requests = [
        (copy(), &dir),
        (
            JobRequest::Move {
                sources: vec![source.clone()],
                destination: dir.clone(),
            },
            &dir,
        ),
        (
            JobRequest::CopyTo {
                source: source.clone(),
                target: file.clone(),
            },
            &file,
        ),
        (
            JobRequest::MoveTo {
                source,
                target: file.clone(),
            },
            &file,
        ),
        (
            JobRequest::TransferChildren {
                operation: quickthorn_api::TransferOperation::Copy,
                parent: path("/src"),
                names: vec![quickthorn_vfs::VfsName::from("file")].into(),
                destination: dir.clone(),
            },
            &dir,
        ),
    ];
    for (request, destination) in requests {
        let spec =
            JobSpec::new(request, ConflictPolicy::Ask).with_transfer_options(TransferOptions {
                verify: true,
                ..TransferOptions::default()
            });
        for result in [engine.submit(spec.clone()), engine.submit_deferred(spec)] {
            assert!(
                matches!(result, Err(OpsError::VerifyUnavailable { destination: actual }) if &actual == destination)
            );
        }
        assert!(engine.jobs().is_empty());
    }
}

#[test]
fn review4_configure_prepared_transfer_requires_its_owner() {
    let owner = engine(false);
    let other = engine(true);
    let prepared = owner
        .prepare_deferred_submission(JobSpec::new(copy(), ConflictPolicy::Ask))
        .unwrap();
    let options = TransferOptions {
        verify: true,
        ..TransferOptions::default()
    };

    let result = other.configure_prepared_transfer(prepared, options);
    assert!(matches!(
        result,
        Err(OpsError::InvalidRequest { message }) if message == "prepared request belongs to another engine"
    ));
    assert!(owner.jobs().is_empty());
    assert!(other.jobs().is_empty());
}

#[test]
fn fast_write_copy_succeeds_and_accepts_unpack_requests() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    std::fs::create_dir_all(&src_dir).expect("mkdir src");
    std::fs::create_dir_all(&dst_dir).expect("mkdir dst");
    std::fs::write(src_dir.join("a.txt"), b"fast-mode payload").expect("seed src");

    let provider = Arc::new(quickthorn_vfs::LocalProvider::new(dir.path().to_path_buf()));
    let (tx, rx) = std::sync::mpsc::channel();
    let engine = Engine::new(provider, move |ev| {
        let _ = tx.send(ev);
    });

    let spec = JobSpec::new(
        JobRequest::Copy {
            sources: vec![path("/src/a.txt")],
            destination: path("/dst"),
        },
        ConflictPolicy::Fail,
    )
    .with_transfer_options(TransferOptions {
        fast_write: true,
        ..TransferOptions::default()
    });
    let id = engine.submit(spec).expect("submit fast copy");
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(5)) {
        if ev.job == id
            && engine
                .job(id)
                .is_some_and(|info| matches!(info.state, quickthorn_api::JobState::Completed))
        {
            break;
        }
    }
    assert_eq!(
        std::fs::read(dst_dir.join("a.txt")).expect("read dst"),
        b"fast-mode payload"
    );

    // Unpack accepts fast_write=true while still rejecting verify/filter/speed_limit.
    let unpack_spec = JobSpec::new(
        JobRequest::Unpack {
            sources: vec![path("/missing.zip")],
            destination: path("/dst"),
            each_to_separate_subdir: false,
            preserve_paths: true,
            filter: None,
        },
        ConflictPolicy::Fail,
    )
    .with_transfer_options(TransferOptions {
        fast_write: true,
        ..TransferOptions::default()
    });
    // Validation must pass (it fails later during scan on missing.zip, not with InvalidRequest).
    let err = engine.submit(unpack_spec).expect_err("missing zip");
    assert!(
        !matches!(err, OpsError::InvalidRequest { .. }),
        "fast_write must be accepted on Unpack requests, got {err:?}"
    );
}
