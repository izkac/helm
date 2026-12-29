#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ConflictDecision, OpKind, PathDisplay, TransferOperation};
use quickthorn_ops::{
    ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal, RouteSummary,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{LocalProvider, VPath, VfsProvider};

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

fn pairs(op: TransferOperation) -> JobRequest {
    JobRequest::TransferPairs {
        op,
        pairs: vec![
            (path("/src/a"), path("/one/x")),
            (path("/src/other/b"), path("/two/y")),
        ],
    }
}

fn fake_fixture() -> FakeVfs {
    FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/a", b"first")
        .dir("/src/other")
        .file_with_content("/src/other/b", b"second")
        .dir("/one")
        .dir("/two")
        .build()
}

fn contents(vfs: &dyn VfsProvider, name: &str) -> Vec<u8> {
    vfs.read(&path(name)).unwrap().read_to_end().unwrap()
}

fn queue(provider: Arc<dyn VfsProvider + Send + Sync>, journal: &Path) -> Engine {
    Engine::open_with_provider_identity(
        provider,
        quickthorn_ops::ProviderIdentity::new("transfer-pairs"),
        Journal::open(journal).unwrap(),
        |_| {},
    )
    .unwrap()
}

#[test]
fn plans_match_exact_requests_including_directory_descendants() {
    let vfs = FakeVfs::builder()
        .dir("/tree")
        .dir("/tree/sub")
        .file("/tree/sub/a", 3)
        .file("/file", 5)
        .dir("/one")
        .dir("/two")
        .build();
    let pairs = vec![
        (path("/tree"), path("/one/x")),
        (path("/file"), path("/two/y")),
    ];
    for op in [TransferOperation::Copy, TransferOperation::Move] {
        let scan = |request| {
            quickthorn_ops::scan(&vfs, &JobSpec::new(request, ConflictPolicy::Fail)).unwrap()
        };
        let expected: Vec<_> = pairs
            .iter()
            .flat_map(|(source, target)| {
                let source = source.clone();
                let target = target.clone();
                let request = match op {
                    TransferOperation::Copy => JobRequest::CopyTo { source, target },
                    TransferOperation::Move => JobRequest::MoveTo { source, target },
                };
                scan(request).items().to_vec()
            })
            .collect();
        let actual = scan(JobRequest::TransferPairs {
            op,
            pairs: pairs.clone(),
        });
        assert_eq!(actual.items(), expected);
        assert!(actual.scan_errors().is_empty());
    }
}

#[test]
fn copies_and_moves_two_paths_and_undoes_both() {
    for (op, kind) in [
        (TransferOperation::Copy, OpKind::Copy),
        (TransferOperation::Move, OpKind::Move),
    ] {
        let vfs = Arc::new(fake_fixture());
        let tmp = tempfile::tempdir().unwrap();
        let engine = queue(vfs.clone(), &tmp.path().join("queue.jsonl"));
        let request = pairs(op);
        assert_eq!(quickthorn_ops::op_kind(&request), kind);
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Fail))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        assert_eq!(contents(&*vfs, "/one/x"), b"first");
        assert_eq!(contents(&*vfs, "/two/y"), b"second");
        for source in ["/src/a", "/src/other/b"] {
            assert_eq!(
                vfs.metadata(&path(source)).is_ok(),
                op == TransferOperation::Copy
            );
        }
        let RouteSummary::Transfer {
            sources,
            destination,
        } = engine.observation(id).unwrap().route
        else {
            panic!("expected transfer route");
        };
        assert_eq!(sources.count, 2);
        assert_eq!(sources.representative, "/src/a");
        assert_eq!(destination, "/one");
        let history = engine.job(id).unwrap();
        assert_eq!(history.kind, kind);
        assert_eq!(
            history.source,
            Some(PathDisplay {
                path: "/src/a".into(),
                count: 2
            })
        );
        assert_eq!(history.destination.as_deref(), Some("/one"));

        let undo = engine.submit_undo().unwrap();
        assert_eq!(engine.wait(undo), Some(JobState::Completed));
        assert_eq!(contents(&*vfs, "/src/a"), b"first");
        assert_eq!(contents(&*vfs, "/src/other/b"), b"second");
        assert!(vfs.metadata(&path("/one/x")).is_err());
        assert!(vfs.metadata(&path("/two/y")).is_err());
    }
}

#[test]
fn conflict_policies_apply_to_each_pair() {
    for (policy, state, first, skipped) in [
        (
            ConflictPolicy::Skip,
            JobState::CompletedWithErrors,
            b"old".as_slice(),
            1,
        ),
        (
            ConflictPolicy::Overwrite,
            JobState::Completed,
            b"first".as_slice(),
            0,
        ),
        (
            ConflictPolicy::Fail,
            JobState::CompletedWithErrors,
            b"old".as_slice(),
            0,
        ),
    ] {
        let vfs = Arc::new(fake_fixture());
        let mut occupied = vfs.write(&path("/one/x"), Default::default()).unwrap();
        occupied.write_all(b"old").unwrap();
        occupied.finish().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let engine = queue(vfs.clone(), &tmp.path().join("queue.jsonl"));
        let id = engine
            .submit(JobSpec::new(pairs(TransferOperation::Copy), policy))
            .unwrap();
        assert_eq!(engine.wait(id), Some(state), "{policy:?}");
        assert_eq!(engine.job(id).unwrap().skipped, skipped);
        assert_eq!(contents(&*vfs, "/one/x"), first);
        assert_eq!(contents(&*vfs, "/two/y"), b"second");
    }
}

#[test]
fn fake_recovery_reuses_the_saved_pairs_and_completed_item() {
    let vfs = Arc::new(fake_fixture());
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("queue.jsonl");
    let request = pairs(TransferOperation::Copy);
    let id = {
        let engine = queue(vfs.clone(), &journal);
        let witness = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: path("/witness"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(witness), Some(JobState::Completed));
        let id = engine
            .submit(JobSpec::new(request.clone(), ConflictPolicy::Fail))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        id
    };
    // FakeVfs is in-memory. Recreate the disk and journal state at the first
    // durable item checkpoint, before the second target was written.
    let mut prefix = String::new();
    let mut declared_format = None;
    let mut submission = None;
    for line in std::fs::read_to_string(&journal).unwrap().lines() {
        prefix.push_str(line);
        prefix.push('\n');
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        if let Some(version) = record["Version"].as_u64() {
            declared_format = Some(version);
        }
        if record["Finished"]["job"] == id.get() {
            break;
        }
        if record["Submitted"]["job"] == id.get() {
            // The completed witness already declared the outcome summary format.
            assert_eq!(declared_format, Some(13));
            submission = Some(record);
        }
    }
    std::fs::write(&journal, &prefix).unwrap();
    vfs.delete(&path("/two/y"), quickthorn_vfs::DeleteMode::Single)
        .unwrap();
    let replayed = quickthorn_ops::replay(&journal).unwrap();
    let recovered = replayed.jobs.iter().find(|job| job.id == id).unwrap();
    assert_eq!(recovered.request, request);
    assert_eq!(recovered.cursor, 1);
    let submission = submission.expect("transfer pairs submission");
    let wrong_version = tmp.path().join("old-version.jsonl");
    std::fs::write(
        &wrong_version,
        format!("{{\"Version\":11}}\n{submission}\n"),
    )
    .unwrap();
    let error = Journal::open(&wrong_version).expect_err("transfer pairs need format 12");
    assert!(error
        .to_string()
        .contains("transfer pairs before format 12 transition"));
    assert!(Journal::open(&journal).unwrap().compact().unwrap());
    let compacted = std::fs::read_to_string(&journal).unwrap();
    let header: serde_json::Value =
        serde_json::from_str(compacted.lines().next().unwrap()).unwrap();
    assert_eq!(header["Version"], 13);
    assert_eq!(
        quickthorn_ops::replay(&journal)
            .unwrap()
            .jobs
            .into_iter()
            .find(|job| job.id == id)
            .unwrap()
            .request,
        request,
    );

    let engine = queue(vfs.clone(), &journal);
    engine.resume_recovered_job(id).unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(contents(&*vfs, "/one/x"), b"first");
    assert_eq!(contents(&*vfs, "/two/y"), b"second");
}

const CHILD_ROOT: &str = "QUICKTHORN_TRANSFER_PAIRS_CRASH_ROOT";

#[test]
fn real_tree_crash_child() {
    let Some(root) = std::env::var_os(CHILD_ROOT).map(std::path::PathBuf::from) else {
        return;
    };
    let engine = queue(
        Arc::new(LocalProvider::new(root.clone())),
        &root.join("queue.jsonl"),
    );
    let id = engine
        .submit(JobSpec::new(
            pairs(TransferOperation::Copy),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    std::fs::write(root.join("checkpoint"), "second pair parked").unwrap();
    loop {
        std::thread::park();
    }
}

#[test]
fn real_tree_resumes_second_pair_after_child_is_killed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["src", "one", "two"] {
        std::fs::create_dir(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("src/a"), b"first").unwrap();
    std::fs::create_dir(root.join("src/other")).unwrap();
    std::fs::write(root.join("src/other/b"), b"second").unwrap();
    std::fs::write(root.join("two/y"), b"occupied").unwrap();
    let request = pairs(TransferOperation::Copy);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "transfer_pairs::real_tree_crash_child",
            "--test-threads=2",
        ])
        .env(CHILD_ROOT, root)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let checkpoint = root.join("checkpoint");
    while !checkpoint.exists() && Instant::now() < deadline {
        assert!(
            child.try_wait().unwrap().is_none(),
            "child exited before checkpoint"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(checkpoint.exists(), "child never reached checkpoint");
    assert_eq!(std::fs::read(root.join("one/x")).unwrap(), b"first");
    assert_eq!(std::fs::read(root.join("two/y")).unwrap(), b"occupied");

    let journal = root.join("queue.jsonl");
    let engine = queue(Arc::new(LocalProvider::new(root.to_path_buf())), &journal);
    let recovered = engine.jobs().pop().unwrap();
    assert_eq!(
        quickthorn_ops::replay(&journal).unwrap().jobs[0].request,
        request
    );
    assert_eq!(recovered.progress.items_done, 1);
    assert_eq!(recovered.state, JobState::AwaitingDecision);
    engine
        .resolve_conflict(recovered.id, ConflictDecision::Overwrite, false)
        .unwrap();
    assert_eq!(engine.wait(recovered.id), Some(JobState::Completed));
    assert_eq!(std::fs::read(root.join("one/x")).unwrap(), b"first");
    assert_eq!(std::fs::read(root.join("two/y")).unwrap(), b"second");
}
