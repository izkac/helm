//! Retry through the durable queue, then inspect the request and its effects.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use quickthorn_api::{JobId, RetryAvailability, RetryOutcome, RetryRefusal, TransferOperation};
use quickthorn_ops::{ConflictPolicy, Engine, ErrorPolicy, JobRequest, JobSpec, JobState, Journal};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{DeleteMode, SetAttributesRequest, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}

fn open(vfs: &Arc<FakeVfs>, path: &Path) -> Engine {
    Engine::open(vfs.clone(), Journal::open(path).unwrap(), |_| {}).unwrap()
}

fn fault(vfs: &FakeVfs, op: OpKind, path: &VPath) {
    vfs.schedule(
        FaultRule::fail(
            op,
            VfsError::Io {
                message: "operation denied".into(),
            },
        )
        .on_path(path),
    );
}

fn submit(engine: &Engine, request: JobRequest) -> JobId {
    engine
        .submit(
            JobSpec::new(request, ConflictPolicy::Fail).with_error_policy(ErrorPolicy::Continue),
        )
        .unwrap()
}

fn successful_retry(engine: &Engine, original: JobId, covered: u64, total: u64) -> JobId {
    assert_eq!(
        engine.job(original).unwrap().retry,
        RetryAvailability::Available { covered, total }
    );
    let RetryOutcome::Submitted {
        job,
        covered: actual,
        total: failures,
    } = engine.retry_failed(original, false).unwrap()
    else {
        panic!("retry must submit");
    };
    assert_eq!((actual, failures), (covered, total));
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    job
}

fn last_request(journal: &Path, job: JobId) -> JobRequest {
    quickthorn_ops::replay(journal)
        .unwrap()
        .jobs
        .into_iter()
        .find(|row| row.id == job)
        .unwrap()
        .request
}

#[test]
fn copy_retries_only_the_failed_exact_pair_and_links_survive_reopen() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .dir("/src")
            .file_with_content("/src/a", b"a")
            .file_with_content("/src/b", b"b")
            .file("/dst/b", 3)
            .build(),
    );
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&vfs, &journal);
    let a = vp("/src/a");
    let b = vp("/src/b");
    let target = vp("/dst/b");
    let original = submit(
        &engine,
        JobRequest::Copy {
            sources: vec![a, b.clone()],
            destination: vp("/dst"),
        },
    );
    assert_eq!(engine.wait(original), Some(JobState::CompletedWithErrors));
    let old_journal = std::fs::read(&journal).unwrap();
    let before = engine.jobs().len();
    let RetryOutcome::DryRun { items, .. } = engine.retry_failed(original, true).unwrap() else {
        panic!("expected retry preview");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].source.as_ref().unwrap().as_str(), b.display());
    assert_eq!(items[0].target.as_str(), target.display());
    assert_eq!(engine.jobs().len(), before);
    assert_eq!(std::fs::read(&journal).unwrap(), old_journal);

    vfs.delete(&target, DeleteMode::Single).unwrap();
    let first = successful_retry(&engine, original, 1, 1);
    assert_eq!(vfs.read(&target).unwrap().read_to_end().unwrap(), b"b");
    assert_eq!(
        vfs.read(&vp("/dst/a")).unwrap().read_to_end().unwrap(),
        b"a"
    );
    assert_eq!(
        last_request(&journal, first),
        JobRequest::TransferPairs {
            op: TransferOperation::Copy,
            pairs: vec![(b, target.clone())],
        }
    );
    assert_eq!(engine.job(first).unwrap().retry_of, Some(original));
    assert_eq!(engine.job(original).unwrap().retried_as, Some(first));
    vfs.delete(&target, DeleteMode::Single).unwrap();
    let second = successful_retry(&engine, original, 1, 1);
    assert_ne!(first, second);
    assert_eq!(engine.job(original).unwrap().retried_as, Some(second));
    drop(engine);

    let reopened = open(&vfs, &journal);
    assert_eq!(reopened.job(original).unwrap().retried_as, Some(second));
    for retry in [first, second] {
        assert_eq!(reopened.job(retry).unwrap().retry_of, Some(original));
    }
    let replayed = quickthorn_ops::replay(&journal).unwrap();
    let retry = replayed.jobs.iter().find(|row| row.id == second).unwrap();
    assert_eq!(retry.conflict, ConflictPolicy::Fail);
    assert_eq!(retry.error, ErrorPolicy::Continue);
}

/// A retry is the review of the original's failures: once submitted, the
/// original no longer needs attention (9.2 critique), across a reopen, while
/// retrying it again stays possible.
#[test]
fn submitting_a_retry_acknowledges_the_originals_failures() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .dir("/src")
            .file_with_content("/src/b", b"b")
            .file("/dst/b", 3)
            .build(),
    );
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&vfs, &journal);
    let original = submit(
        &engine,
        JobRequest::Copy {
            sources: vec![vp("/src/b")],
            destination: vp("/dst"),
        },
    );
    assert_eq!(engine.wait(original), Some(JobState::CompletedWithErrors));
    assert_eq!(engine.has_unreviewed_issues(original), Some(true));
    let RetryOutcome::DryRun { .. } = engine.retry_failed(original, true).unwrap() else {
        panic!("expected retry preview");
    };
    assert_eq!(engine.has_unreviewed_issues(original), Some(true));

    vfs.delete(&vp("/dst/b"), DeleteMode::Single).unwrap();
    successful_retry(&engine, original, 1, 1);
    assert_eq!(engine.has_unreviewed_issues(original), Some(false));
    assert_eq!(
        engine.job(original).unwrap().retry,
        RetryAvailability::Available {
            covered: 1,
            total: 1
        }
    );
    drop(engine);
    assert_eq!(
        open(&vfs, &journal).has_unreviewed_issues(original),
        Some(false)
    );
}

#[test]
fn move_retries_the_exact_move_pair_and_removes_the_source() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"source")
            .file("/b", 1)
            .build(),
    );
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&vfs, &journal);
    let source = vp("/a");
    let target = vp("/b");
    let original = submit(
        &engine,
        JobRequest::MoveTo {
            source: source.clone(),
            target: target.clone(),
        },
    );
    assert!(engine.wait(original).unwrap().is_terminal());
    vfs.delete(&target, DeleteMode::Single).unwrap();
    let retry = successful_retry(&engine, original, 1, 1);
    assert_eq!(
        last_request(&journal, retry),
        JobRequest::TransferPairs {
            op: TransferOperation::Move,
            pairs: vec![(source.clone(), target.clone())],
        }
    );
    assert!(vfs.metadata(&source).is_err());
    assert_eq!(vfs.read(&target).unwrap().read_to_end().unwrap(), b"source");
}

fn exercise(
    original: JobRequest,
    expected: JobRequest,
    fixture: impl Fn() -> FakeVfs,
    op: OpKind,
    path: &str,
) -> Arc<FakeVfs> {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let failing = Arc::new(fixture());
    let engine = open(&failing, &journal);
    fault(&failing, op, &vp(path));
    let original = submit(&engine, original);
    assert!(engine.wait(original).unwrap().is_terminal());
    assert!(failing.unfired_faults().is_empty());
    drop(engine);

    // Reopen against the same starting files with the provider fault removed.
    let vfs = Arc::new(fixture());
    let engine = open(&vfs, &journal);
    let retry = successful_retry(&engine, original, 1, 1);
    assert_eq!(last_request(&journal, retry), expected);
    vfs
}

#[test]
fn delete_retries_failed_targets_with_recursive_flag() {
    let fixture = || FakeVfs::builder().file("/a", 1).file("/b", 1).build();
    let expected = JobRequest::Delete {
        targets: vec![vp("/b")],
        recursive: true,
    };
    let vfs = exercise(
        JobRequest::Delete {
            targets: vec![vp("/a"), vp("/b")],
            recursive: true,
        },
        expected,
        fixture,
        OpKind::Delete,
        "/b",
    );
    assert!(vfs.metadata(&vp("/a")).is_ok());
    assert!(vfs.metadata(&vp("/b")).is_err());
}

#[test]
fn trash_retries_failed_targets_with_trash_semantics() {
    let fixture = || FakeVfs::builder().file("/a", 1).file("/b", 1).build();
    let vfs = exercise(
        JobRequest::Trash {
            targets: vec![vp("/a"), vp("/b")],
        },
        JobRequest::Trash {
            targets: vec![vp("/b")],
        },
        fixture,
        OpKind::Delete,
        "/b",
    );
    assert!(vfs.metadata(&vp("/a")).is_ok());
    assert!(vfs.metadata(&vp("/b")).is_err());
}

#[test]
fn attributes_retry_keeps_the_patch_and_recursive_flag() {
    let fixture = || FakeVfs::builder().file("/a", 1).file("/b", 1).build();
    let attributes = SetAttributesRequest {
        mtime: Some(1_720_000_000),
        ..Default::default()
    };
    let change = |targets| JobRequest::ChangeAttributes {
        targets,
        recursive: true,
        attributes,
    };
    let vfs = exercise(
        change(vec![vp("/a"), vp("/b")]),
        change(vec![vp("/b")]),
        fixture,
        OpKind::SetAttributes,
        "/b",
    );
    assert_eq!(
        vfs.attributes_of(&vp("/b")).unwrap().mtime,
        attributes.mtime
    );
}

#[test]
fn rename_retries_the_original_pair_after_scan_failure() {
    let fixture = || FakeVfs::builder().file("/a", 1).build();
    let request = JobRequest::Rename {
        from: vp("/a"),
        to: vp("/b"),
    };
    let vfs = exercise(request.clone(), request, fixture, OpKind::Metadata, "/a");
    assert!(vfs.metadata(&vp("/a")).is_err());
    assert!(vfs.metadata(&vp("/b")).is_ok());
}

#[test]
fn multi_rename_retries_failed_pairs_only() {
    let fixture = || FakeVfs::builder().file("/a", 1).file("/b", 2).build();
    let failed = (vp("/b"), vp("/new_b"));
    let vfs = exercise(
        JobRequest::MultiRename {
            pairs: vec![(vp("/a"), vp("/new_a")), failed.clone()],
        },
        JobRequest::MultiRename {
            pairs: vec![failed],
        },
        fixture,
        OpKind::Rename,
        "/b",
    );
    assert_eq!(vfs.metadata(&vp("/new_b")).unwrap().size, 2);
    assert!(vfs.metadata(&vp("/b")).is_err());
}

#[test]
fn mkdir_retries_the_original_path() {
    let request = JobRequest::Mkdir { path: vp("/new") };
    let vfs = exercise(
        request.clone(),
        request,
        FakeVfs::empty,
        OpKind::Mkdir,
        "/new",
    );
    assert!(vfs.metadata(&vp("/new")).unwrap().is_dir());
}

#[test]
fn mkdir_all_retries_the_full_path_with_its_original_levels() {
    let failing = Arc::new(FakeVfs::empty());
    let request = JobRequest::MkdirAll {
        path: vp("/new/child"),
        levels: 2,
    };
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&failing, &journal);
    fault(&failing, OpKind::Mkdir, &vp("/new"));
    let original = engine
        .submit(
            JobSpec::new(request.clone(), ConflictPolicy::Fail)
                .with_error_policy(ErrorPolicy::Stop),
        )
        .unwrap();
    assert!(engine.wait(original).unwrap().is_terminal());
    drop(engine);
    let vfs = Arc::new(FakeVfs::empty());
    let engine = open(&vfs, &journal);
    let retry = successful_retry(&engine, original, 1, 1);
    assert_eq!(last_request(&journal, retry), request);
    let replayed = quickthorn_ops::replay(&journal).unwrap();
    let row = replayed.jobs.iter().find(|row| row.id == retry).unwrap();
    assert_eq!(row.error, ErrorPolicy::Stop);
    assert!(vfs.metadata(&vp("/new/child")).unwrap().is_dir());
}

#[test]
fn create_file_retries_an_empty_file_at_the_original_path() {
    let request = JobRequest::CreateFile { path: vp("/new") };
    let vfs = exercise(
        request.clone(),
        request,
        FakeVfs::empty,
        OpKind::Write,
        "/new",
    );
    assert_eq!(vfs.read(&vp("/new")).unwrap().read_to_end().unwrap(), b"");
}

fn assert_refusal(engine: &Engine, job: JobId, reason: RetryRefusal) {
    if let Some(row) = engine.job(job) {
        assert_eq!(row.retry, RetryAvailability::Unavailable { reason });
    }
    let before = engine.jobs().len();
    for dry_run in [false, true] {
        assert_eq!(
            engine.retry_failed(job, dry_run).unwrap(),
            RetryOutcome::Refused(reason)
        );
    }
    assert_eq!(engine.jobs().len(), before);
}

#[test]
fn running_jobs_refuse_retry() {
    let vfs = Arc::new(FakeVfs::builder().file("/a", 1).dir("/dst").build());
    let (hang, gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(hang);
    let dir = tempfile::tempdir().unwrap();
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let job = submit(
        &engine,
        JobRequest::Copy {
            sources: vec![vp("/a")],
            destination: vp("/dst"),
        },
    );
    let entered = gate.wait_until_entered(std::time::Duration::from_secs(5));
    let preview = engine.retry_failed(job, true);
    let retry = engine.retry_failed(job, false);
    let row = engine.job(job).unwrap();
    gate.release();
    assert!(entered);
    assert_eq!(
        row.retry,
        RetryAvailability::Unavailable {
            reason: RetryRefusal::NotFinished
        }
    );
    assert_eq!(
        preview.unwrap(),
        RetryOutcome::Refused(RetryRefusal::NotFinished)
    );
    assert_eq!(
        retry.unwrap(),
        RetryOutcome::Refused(RetryRefusal::NotFinished)
    );
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(engine.jobs().len(), 1);
}

#[test]
fn dismissed_jobs_and_unknown_ids_are_missing_from_history() {
    let vfs = Arc::new(FakeVfs::empty());
    let dir = tempfile::tempdir().unwrap();
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let job = submit(&engine, JobRequest::Mkdir { path: vp("/new") });
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_refusal(&engine, job, RetryRefusal::NothingToRetry);
    engine.dismiss_history_job(job).unwrap();
    assert_refusal(&engine, job, RetryRefusal::NotInHistory);
    assert_refusal(
        &engine,
        JobId::new(job.get() + 1),
        RetryRefusal::NotInHistory,
    );
}

#[test]
fn transfer_scan_failure_without_source_cannot_be_rebuilt() {
    let vfs = Arc::new(FakeVfs::builder().dir("/dst").build());
    let dir = tempfile::tempdir().unwrap();
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let job = submit(
        &engine,
        JobRequest::Copy {
            sources: vec![vp("/absent")],
            destination: vp("/dst"),
        },
    );
    assert!(engine.wait(job).unwrap().is_terminal());
    assert_eq!(engine.failures(job, 0, 1).unwrap().total, 1);
    assert_refusal(&engine, job, RetryRefusal::NothingToRetry);
}

#[test]
fn archive_failures_are_unsupported_and_legacy_details_take_precedence() {
    let vfs = Arc::new(FakeVfs::empty());
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&vfs, &journal);
    let job = submit(
        &engine,
        JobRequest::Pack {
            sources: vec![vp("/missing")],
            destination: vp("/archive.zip"),
        },
    );
    assert!(engine.wait(job).unwrap().is_terminal());
    assert_eq!(engine.failures(job, 0, 1).unwrap().total, 1);
    assert_refusal(&engine, job, RetryRefusal::Unsupported);
    drop(engine);
    let mut legacy = String::new();
    for line in std::fs::read_to_string(&journal).unwrap().lines() {
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        if record.get("FailedItems").is_none() && record["Version"] != 12 {
            legacy.push_str(line);
            legacy.push('\n');
        }
    }
    std::fs::write(&journal, legacy).unwrap();
    assert_refusal(&open(&vfs, &journal), job, RetryRefusal::DetailsUnavailable);
}

#[test]
fn capped_delete_submits_the_recorded_thousand_of_five_thousand() {
    let targets: Vec<_> = (0..5_000).map(|i| vp(&format!("/item-{i:04}"))).collect();
    let fixture = || {
        let builder = targets.iter().fold(FakeVfs::builder(), |builder, path| {
            builder.file(&path.display(), 1)
        });
        Arc::new(builder.build())
    };
    let failing = fixture();
    failing.schedule(FaultRule::fail(
        OpKind::Delete,
        VfsError::Io {
            message: "delete denied".into(),
        },
    ));
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&failing, &journal);
    let original = submit(
        &engine,
        JobRequest::Delete {
            targets: targets.clone(),
            recursive: false,
        },
    );
    assert_eq!(engine.wait(original), Some(JobState::CompletedWithErrors));
    let retained = &targets[..targets.len().min(1_000)];
    let RetryOutcome::DryRun { items, .. } = engine.retry_failed(original, true).unwrap() else {
        panic!("expected preview");
    };
    assert_eq!(items.len(), retained.len());
    assert_eq!(
        engine.job(original).unwrap().retry,
        RetryAvailability::Available {
            covered: retained.len() as u64,
            total: targets.len() as u64
        }
    );
    drop(engine);
    let vfs = fixture();
    let engine = open(&vfs, &journal);
    let retry = successful_retry(
        &engine,
        original,
        retained.len() as u64,
        targets.len() as u64,
    );
    assert_eq!(
        last_request(&journal, retry),
        JobRequest::Delete {
            targets: retained.to_vec(),
            recursive: false
        }
    );
    assert!(retained.iter().all(|path| vfs.metadata(path).is_err()));
    assert!(vfs.metadata(&targets[retained.len()]).is_ok());
}

type Files = BTreeMap<String, Vec<u8>>;

fn files(entries: &[(&str, &[u8])]) -> Files {
    entries
        .iter()
        .map(|(name, bytes)| ((*name).to_owned(), bytes.to_vec()))
        .collect()
}

fn holding(files: Files) -> Arc<FakeVfs> {
    let builder = files
        .into_iter()
        .fold(FakeVfs::builder(), |builder, (name, bytes)| {
            builder.file_with_content(&format!("/{name}"), bytes)
        });
    Arc::new(builder.build())
}

/// Every file directly under `/`, with its bytes.
fn root_files(vfs: &FakeVfs) -> Files {
    vfs.inspect(&vp("/"))
        .unwrap()
        .names()
        .into_iter()
        .map(|name| {
            let path = vp(&format!("/{name}"));
            (name, vfs.read(&path).unwrap().read_to_end().unwrap())
        })
        .collect()
}

fn pairs(entries: &[(&str, &str)]) -> Vec<(VPath, VPath)> {
    entries
        .iter()
        .map(|(from, to)| (vp(from), vp(to)))
        .collect()
}

struct Interrupted {
    /// What the failed run left on disk.
    leftover: Files,
    /// The pairs the retry preview listed.
    preview: Vec<(VPath, VPath)>,
    /// How many recorded failures the preview said it covers.
    preview_covered: u64,
    /// The request the retry journaled.
    request: JobRequest,
    /// The files once the retry completed.
    after: Files,
}

/// Run a multi-rename whose renames from `fail_on` are refused, then retry it
/// on a provider holding exactly what the failed run left behind.
fn retry_interrupted_multi_rename(
    start: &[(&str, &[u8])],
    renames: &[(&str, &str)],
    fail_on: &str,
) -> Interrupted {
    let failing = holding(files(start));
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&failing, &journal);
    fault(&failing, OpKind::Rename, &vp(fail_on));
    let original = submit(
        &engine,
        JobRequest::MultiRename {
            pairs: pairs(renames),
        },
    );
    assert!(engine.wait(original).unwrap().is_terminal());
    assert!(failing.unfired_faults().is_empty());
    let total = engine.failures(original, 0, 10).unwrap().total;
    drop(engine);
    let leftover = root_files(&failing);

    let vfs = holding(leftover.clone());
    let engine = open(&vfs, &journal);
    let RetryOutcome::DryRun {
        items,
        covered: preview_covered,
    } = engine.retry_failed(original, true).unwrap()
    else {
        panic!("expected retry preview");
    };
    let preview = items
        .iter()
        .map(|item| {
            (
                vp(item.source.as_ref().unwrap().as_str()),
                vp(item.target.as_str()),
            )
        })
        .collect();
    // One refused rename is one failure, and the retry covers it.
    assert_eq!(total, 1);
    let retry = successful_retry(&engine, original, total, total);
    Interrupted {
        leftover,
        preview,
        preview_covered,
        request: last_request(&journal, retry),
        after: root_files(&vfs),
    }
}

#[test]
fn swap_whose_second_park_failed_is_finished_from_the_first_temp() {
    let run = retry_interrupted_multi_rename(
        &[("a", b"A"), ("b", b"B")],
        &[("/a", "/b"), ("/b", "/a")],
        "/b",
    );
    // The first file was parked; the second never moved.
    assert_eq!(
        run.leftover,
        files(&[(".quickthorn-mr-0", b"A"), ("b", b"B")])
    );
    let expected = pairs(&[("/.quickthorn-mr-0", "/b"), ("/b", "/a")]);
    assert_eq!(run.preview, expected);
    assert_eq!(run.request, JobRequest::MultiRename { pairs: expected });
    assert_eq!(run.after, files(&[("a", b"B"), ("b", b"A")]));
}

#[test]
fn dry_run_of_a_half_done_swap_counts_only_the_failed_pair() {
    let run = retry_interrupted_multi_rename(
        &[("a", b"A"), ("b", b"B")],
        &[("/a", "/b"), ("/b", "/a")],
        "/b",
    );
    // Both pairs are listed; only `b`'s refused park is a recorded failure.
    assert_eq!(run.preview.len(), 2);
    assert_eq!(run.preview_covered, 1);
}

#[test]
fn swap_whose_final_move_failed_is_finished_from_both_temps() {
    let run = retry_interrupted_multi_rename(
        &[("a", b"A"), ("b", b"B")],
        &[("/a", "/b"), ("/b", "/a")],
        "/.quickthorn-mr-0",
    );
    // Both files were parked; neither reached its new name.
    assert_eq!(
        run.leftover,
        files(&[(".quickthorn-mr-0", b"A"), (".quickthorn-mr-1", b"B")])
    );
    assert_eq!(
        run.preview,
        pairs(&[("/.quickthorn-mr-0", "/b"), ("/.quickthorn-mr-1", "/a")])
    );
    assert_eq!(run.after, files(&[("a", b"B"), ("b", b"A")]));
}

#[test]
fn file_already_at_its_new_name_is_not_renamed_again() {
    let run = retry_interrupted_multi_rename(
        &[("a", b"A"), ("b", b"B"), ("c", b"C")],
        &[("/a", "/b"), ("/b", "/a"), ("/c", "/d")],
        "/.quickthorn-mr-1",
    );
    // `b` already holds A: that rename landed before the failure.
    assert_eq!(
        run.leftover,
        files(&[
            (".quickthorn-mr-1", b"B"),
            (".quickthorn-mr-2", b"C"),
            ("b", b"A")
        ])
    );
    assert_eq!(
        run.preview,
        pairs(&[("/.quickthorn-mr-1", "/a"), ("/.quickthorn-mr-2", "/d")])
    );
    assert_eq!(run.after, files(&[("a", b"B"), ("b", b"A"), ("d", b"C")]));
}

#[test]
fn renamed_file_that_is_gone_is_left_out_and_not_counted() {
    let failing = holding(files(&[("a", b"A"), ("b", b"B")]));
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&failing, &journal);
    fault(&failing, OpKind::Rename, &vp("/b"));
    let original = submit(
        &engine,
        JobRequest::MultiRename {
            pairs: pairs(&[("/a", "/b"), ("/b", "/a")]),
        },
    );
    assert!(engine.wait(original).unwrap().is_terminal());
    drop(engine);
    let mut leftover = root_files(&failing);
    // The file whose rename failed is removed by hand before the retry.
    assert!(leftover.remove("b").is_some());
    let vfs = holding(leftover);
    let engine = open(&vfs, &journal);
    let total = engine.failures(original, 0, 10).unwrap().total;
    // History reads no storage, so it still counts the failed pair.
    assert_eq!(
        engine.job(original).unwrap().retry,
        RetryAvailability::Available {
            covered: total,
            total
        }
    );
    let RetryOutcome::DryRun { items, .. } = engine.retry_failed(original, true).unwrap() else {
        panic!("expected retry preview");
    };
    let preview: Vec<_> = items
        .iter()
        .map(|item| {
            (
                vp(item.source.as_ref().unwrap().as_str()),
                vp(item.target.as_str()),
            )
        })
        .collect();
    assert_eq!(preview, pairs(&[("/.quickthorn-mr-0", "/b")]));
    let RetryOutcome::Submitted {
        job,
        covered,
        total: failures,
    } = engine.retry_failed(original, false).unwrap()
    else {
        panic!("retry must submit");
    };
    assert_eq!((covered, failures), (0, total));
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(root_files(&vfs), files(&[("b", b"A")]));

    // Nothing is left where the failed job left it: nothing to retry.
    vfs.delete(&vp("/b"), DeleteMode::Single).unwrap();
    assert_eq!(
        engine.retry_failed(original, true).unwrap(),
        RetryOutcome::Refused(RetryRefusal::NothingToRetry)
    );
}

#[test]
fn swap_after_a_missing_source_parks_beside_a_shifted_leftover_temp() {
    let failing = holding(files(&[("a", b"A"), ("b", b"B")]));
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let engine = open(&failing, &journal);
    fault(&failing, OpKind::Rename, &vp("/b"));
    let original = submit(
        &engine,
        JobRequest::MultiRename {
            pairs: pairs(&[("/z", "/w"), ("/a", "/b"), ("/b", "/a")]),
        },
    );
    assert!(engine.wait(original).unwrap().is_terminal());
    drop(engine);
    let leftover = root_files(&failing);
    assert_eq!(leftover, files(&[(".quickthorn-mr-1", b"A"), ("b", b"B")]));
    let vfs = holding(leftover);
    let engine = open(&vfs, &journal);
    let total = engine.failures(original, 0, 10).unwrap().total;
    // The missing `/z` is a failure too, and is left out: nothing is there.
    let RetryOutcome::Submitted { job, covered, .. } =
        engine.retry_failed(original, false).unwrap()
    else {
        panic!("retry must submit");
    };
    assert_eq!(covered, total - 1);
    // The retry's second pair would park at `.quickthorn-mr-1`, where its first
    // pair still starts when planned.
    assert_eq!(
        last_request(&journal, job),
        JobRequest::MultiRename {
            pairs: pairs(&[("/.quickthorn-mr-1", "/b"), ("/b", "/a")]),
        }
    );
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(root_files(&vfs), files(&[("a", b"B"), ("b", b"A")]));
}

#[test]
fn three_way_cycle_is_finished_without_parking_on_a_leftover_temp() {
    let run = retry_interrupted_multi_rename(
        &[("a", b"A"), ("b", b"B"), ("c", b"C")],
        &[("/a", "/b"), ("/b", "/c"), ("/c", "/a")],
        "/b",
    );
    assert_eq!(
        run.leftover,
        files(&[
            (".quickthorn-mr-0", b"A"),
            (".quickthorn-mr-2", b"C"),
            ("b", b"B")
        ])
    );
    assert_eq!(
        run.preview,
        pairs(&[
            ("/.quickthorn-mr-0", "/b"),
            ("/b", "/c"),
            ("/.quickthorn-mr-2", "/a")
        ])
    );
    assert_eq!(run.after, files(&[("a", b"C"), ("b", b"A"), ("c", b"B")]));
}
