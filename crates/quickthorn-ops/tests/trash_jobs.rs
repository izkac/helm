//! Engine-level tests for `JobRequest::TrashRestore` and `JobRequest::TrashPurge`
//! (Tasks 2.1 and 2.2 of `trash-browse-and-restore`).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, DecisionAvailability, Engine, JobRequest, JobSpec, JobState,
    JobSummary, Journal, ParkedDecisions, TrashItemFailureKind, TrashRestoreDestination,
};
use quickthorn_platform::trash::{
    FakeSeedItem, FakeTrash, Trash, TrashEnumerateOptions, TrashInventory, TrashInventoryItem,
    TrashInventoryOutcome, TrashRestoreError,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{LocalProvider, VPath};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn wait_for(
    engine: &Engine,
    id: quickthorn_api::JobId,
    predicate: impl Fn(&JobSummary) -> bool,
) -> JobSummary {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let summary = engine.job(id).expect("job exists");
        if predicate(&summary) {
            return summary;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for job {id}; last state: {:?}",
            summary.state
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn list_fake(trash: &FakeTrash) -> Vec<TrashInventoryItem> {
    let cancel = AtomicBool::new(false);
    match trash
        .list(&TrashEnumerateOptions::default(), &cancel)
        .expect("list FakeTrash")
    {
        TrashInventoryOutcome::Supported(snapshot) => snapshot.items,
        TrashInventoryOutcome::Unsupported { reason } => {
            panic!("unexpected unsupported FakeTrash: {reason}")
        }
    }
}

#[test]
fn restore_job_reports_per_item_outcomes_including_missing_or_spent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let vfs = Arc::new(FakeVfs::builder().build());
    let trash = Arc::new(FakeTrash::new());
    let a = trash.seed_item(
        FakeSeedItem::virtual_file("a.txt", b"alpha".to_vec())
            .with_original_path(root.join("a.txt"))
            .with_deleted_at(1_700_000_001),
    );
    let b = trash.seed_item(
        FakeSeedItem::virtual_file("b.txt", b"beta".to_vec())
            .with_original_path(root.join("b.txt"))
            .with_deleted_at(1_700_000_002),
    );
    let c = trash.seed_item(
        FakeSeedItem::virtual_file("c.txt", b"gamma".to_vec())
            .with_original_path(root.join("c.txt"))
            .with_deleted_at(1_700_000_003),
    );

    let items: Vec<_> = list_fake(&trash).into_iter().map(|i| i.to_ref()).collect();
    assert_eq!(items.len(), 3);
    // Externally remove `b.txt` before the job runs.
    assert!(trash.remove_item_externally(&b));

    let engine = Engine::new(vfs, |_| {}).with_trash(trash.clone());
    let job_id = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items,
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit restore");

    let summary = wait_for(&engine, job_id, |s| s.state.is_terminal());
    assert_eq!(summary.verb, "trash-restore");
    assert_eq!(summary.state, JobState::CompletedWithErrors);
    assert_eq!(summary.progress.items_done, 3);
    assert_eq!(summary.progress.items_total, 3);
    assert_eq!(summary.failure_count, 1);
    assert_eq!(trash.restore_call_count(), 3);

    let failures = engine.failures(job_id, 0, 10).expect("failures");
    assert_eq!(failures.total, 1);
    assert_eq!(failures.failures.len(), 1);
    assert_eq!(
        failures.failures[0].trash_failure,
        Some(TrashItemFailureKind::MissingOrSpent)
    );

    // Remaining inventory should be empty (`a` and `c` restored, `b` was already gone).
    let remaining = list_fake(&trash);
    assert!(
        remaining.is_empty(),
        "expected empty trash, got {remaining:?}"
    );
    let _ = (a, c);
}

#[test]
fn restore_collision_parks_without_overwrite_and_supports_skip_rename_named_fail() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let orig = root.join("doc.txt");
    std::fs::write(&orig, b"trashed-version").expect("write original");

    let provider = Arc::new(LocalProvider::new(root.clone()));
    let trash = Arc::new(FakeTrash::new());
    trash.move_to_trash(&orig).expect("move to trash");
    assert!(!orig.exists());

    // Recreate occupant at original path.
    std::fs::write(&orig, b"current-occupant").expect("write occupant");
    let item_ref = list_fake(&trash)
        .into_iter()
        .next()
        .expect("trashed item")
        .to_ref();

    let engine = Engine::new(provider.clone(), |_| {}).with_trash(trash.clone());

    // Overwrite and OverwriteOlder policies are refused at submission.
    for forbidden in [ConflictPolicy::Overwrite, ConflictPolicy::OverwriteOlder] {
        let err = engine
            .submit(JobSpec::new(
                JobRequest::TrashRestore {
                    items: vec![item_ref.clone()],
                    destination: TrashRestoreDestination::OriginalPath,
                },
                forbidden,
            ))
            .expect_err("restore must reject overwrite policy");
        assert!(
            err.to_string().to_ascii_lowercase().contains("overwrite"),
            "unexpected error: {err}"
        );
    }

    // 1) Ask -> parks without Overwrite, Overwrite resolution is refused, Skip succeeds cleanly.
    let ask_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![item_ref.clone()],
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit ask");
    let parked = wait_for(&engine, ask_job, |s| s.state == JobState::AwaitingDecision);
    let Some(ParkedDecisions::Collision(decisions)) = &parked.decisions else {
        panic!("expected collision decisions, got {:?}", parked.decisions);
    };
    assert!(matches!(
        decisions.overwrite,
        DecisionAvailability::Unavailable { .. }
    ));
    assert!(matches!(
        decisions.overwrite_older,
        Some(DecisionAvailability::Unavailable { .. })
    ));
    assert_eq!(decisions.skip, DecisionAvailability::Available);
    assert_eq!(decisions.rename, DecisionAvailability::Available);
    assert_eq!(decisions.fail, DecisionAvailability::Available);
    assert_eq!(decisions.supplied_name, DecisionAvailability::Available);

    assert!(
        engine
            .resolve_conflict(ask_job, ConflictDecision::Overwrite, false)
            .is_err(),
        "Overwrite decision must be refused on restore collision"
    );
    assert!(
        engine
            .resolve_conflict(ask_job, ConflictDecision::OverwriteOlder, false)
            .is_err(),
        "OverwriteOlder decision must be refused on restore collision"
    );

    engine
        .resolve_conflict(ask_job, ConflictDecision::Skip, false)
        .expect("skip conflict");
    let skipped = wait_for(&engine, ask_job, |s| s.state.is_terminal());
    assert_eq!(skipped.skipped, 1);
    assert_eq!(skipped.failure_count, 0);
    assert_eq!(std::fs::read(&orig).expect("occupant"), b"current-occupant");
    assert_eq!(
        list_fake(&trash).len(),
        1,
        "skipped item must stay in trash"
    );

    // 2) Ask -> Rename restores beside the occupant without overwriting it.
    let rename_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![item_ref.clone()],
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit rename ask");
    wait_for(&engine, rename_job, |s| {
        s.state == JobState::AwaitingDecision
    });
    engine
        .resolve_conflict(rename_job, ConflictDecision::Rename, false)
        .expect("resolve rename");
    let renamed = wait_for(&engine, rename_job, |s| s.state.is_terminal());
    assert_eq!(renamed.state, JobState::Completed);
    assert_eq!(std::fs::read(&orig).expect("occupant"), b"current-occupant");
    let beside = root.join("doc (2).txt");
    assert_eq!(
        std::fs::read(&beside).expect("restored beside"),
        b"trashed-version"
    );

    // 3) Trash again, collide again, resolve with supplied name ("Restore with another name").
    trash.move_to_trash(&beside).expect("trash beside");
    let item_ref2 = list_fake(&trash)
        .into_iter()
        .next()
        .expect("item 2")
        .to_ref();
    std::fs::write(&beside, b"second-occupant").expect("occupy beside");

    let named_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![item_ref2],
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit named ask");
    let parked2 = wait_for(&engine, named_job, |s| {
        s.state == JobState::AwaitingDecision
    });
    engine
        .resolve_conflict_named_observed(
            named_job,
            "recovered-custom.txt",
            Some(parked2.generation),
        )
        .expect("resolve with custom name");
    let named_done = wait_for(&engine, named_job, |s| s.state.is_terminal());
    assert_eq!(named_done.state, JobState::Completed);
    assert_eq!(
        std::fs::read(root.join("recovered-custom.txt")).expect("custom restored"),
        b"trashed-version"
    );
    assert_eq!(
        std::fs::read(&beside).expect("second occupant untouched"),
        b"second-occupant"
    );

    // 4) Fail policy records failure and preserves occupant + trash item.
    trash
        .move_to_trash(&root.join("recovered-custom.txt"))
        .expect("trash custom");
    let item_ref3 = list_fake(&trash)
        .into_iter()
        .next()
        .expect("item 3")
        .to_ref();
    std::fs::write(root.join("recovered-custom.txt"), b"third-occupant").expect("occupy custom");

    let fail_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![item_ref3],
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit fail");
    let failed = wait_for(&engine, fail_job, |s| s.state.is_terminal());
    assert_eq!(failed.failure_count, 1);
    assert_eq!(
        std::fs::read(root.join("recovered-custom.txt")).expect("third occupant untouched"),
        b"third-occupant"
    );
    assert_eq!(list_fake(&trash).len(), 1);
}

#[test]
fn restore_recreates_missing_parents_and_lists_them_in_job_summary() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let nested = root.join("sub").join("deep");
    let file = nested.join("notes.txt");

    let provider = Arc::new(LocalProvider::new(root.clone()));
    let trash = Arc::new(FakeTrash::new());
    trash.seed_item(
        FakeSeedItem::virtual_file("notes.txt", b"hello-parents".to_vec())
            .with_original_path(&file),
    );
    assert!(!root.join("sub").exists());

    let item_ref = list_fake(&trash).into_iter().next().expect("item").to_ref();
    let engine = Engine::new(provider, |_| {}).with_trash(trash);
    let job_id = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![item_ref],
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    let summary = wait_for(&engine, job_id, |s| s.state.is_terminal());
    assert_eq!(summary.state, JobState::Completed);
    assert_eq!(
        std::fs::read(&file).expect("restored bytes"),
        b"hello-parents"
    );
    assert_eq!(
        summary.recreated_parents.len(),
        2,
        "expected both missing parents recorded, got {:?}",
        summary.recreated_parents
    );
    assert!(summary.recreated_parents.iter().any(|p| p.ends_with("sub")));
    assert!(summary
        .recreated_parents
        .iter()
        .any(|p| p.ends_with("deep")));
}

#[test]
fn restore_to_local_folder_and_typed_failures() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let dest_dir = root.join("target");
    std::fs::create_dir_all(&dest_dir).expect("mkdir target");

    let src = root.join("piece.txt");
    std::fs::write(&src, b"moved-elsewhere").expect("write");

    let provider = Arc::new(LocalProvider::new(root.clone()));
    let trash = Arc::new(FakeTrash::new());
    trash.move_to_trash(&src).expect("trash");

    let k_xdev = trash.seed_item(
        FakeSeedItem::virtual_file("xdev.txt", b"x".to_vec())
            .with_original_path(root.join("xdev.txt")),
    );
    let k_unavail = trash.seed_item(
        FakeSeedItem::virtual_file("unavail.txt", b"u".to_vec()).without_original_path(),
    );
    let k_refused = trash.seed_item(
        FakeSeedItem::virtual_file("refused.txt", b"r".to_vec())
            .with_original_path(root.join("refused.txt")),
    );
    trash.inject_restore_error(
        &k_xdev,
        TrashRestoreError::CrossVolume {
            path: root.join("target").join("xdev.txt").display().to_string(),
            reason: "different filesystem".to_string(),
        },
    );
    trash.inject_restore_error(
        &k_unavail,
        TrashRestoreError::OriginalVolumeUnavailable {
            path: "unavail.txt".to_string(),
            reason: "original volume is not mounted".to_string(),
        },
    );
    trash.inject_restore_error(
        &k_refused,
        TrashRestoreError::Refused {
            path: root
                .join("target")
                .join("refused.txt")
                .display()
                .to_string(),
            reason: "permission denied".to_string(),
        },
    );

    let all_items = list_fake(&trash);
    let piece_ref = all_items
        .iter()
        .find(|i| i.display_name() == "piece.txt")
        .expect("piece")
        .to_ref();
    let xdev_ref = all_items.iter().find(|i| i.key == k_xdev).unwrap().to_ref();
    let unavail_ref = all_items
        .iter()
        .find(|i| i.key == k_unavail)
        .unwrap()
        .to_ref();
    let refused_ref = all_items
        .iter()
        .find(|i| i.key == k_refused)
        .unwrap()
        .to_ref();

    let engine = Engine::new(provider, |_| {}).with_trash(trash);
    let job_id = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![piece_ref, xdev_ref, unavail_ref, refused_ref],
                destination: TrashRestoreDestination::Folder(vp("/target")),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit restore-to");

    let summary = wait_for(&engine, job_id, |s| s.state.is_terminal());
    assert_eq!(summary.state, JobState::CompletedWithErrors);
    assert_eq!(summary.failure_count, 3);
    assert_eq!(
        std::fs::read(dest_dir.join("piece.txt")).expect("restored to folder"),
        b"moved-elsewhere"
    );

    let failures = engine.failures(job_id, 0, 10).expect("failures");
    let kinds: Vec<_> = failures.failures.iter().map(|f| f.trash_failure).collect();
    assert_eq!(
        kinds,
        vec![
            Some(TrashItemFailureKind::CrossVolume),
            Some(TrashItemFailureKind::OriginalVolumeUnavailable),
            Some(TrashItemFailureKind::Refused),
        ]
    );
}

#[test]
fn interrupted_purge_resumes_without_repeating_and_re_verifies_identity() {
    use std::path::Path;
    use std::sync::mpsc;

    struct PauseAfterFirstPurge {
        inner: Arc<FakeTrash>,
        first_done_tx: std::sync::Mutex<Option<mpsc::Sender<()>>>,
        release_second_rx: std::sync::Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl Trash for PauseAfterFirstPurge {
        fn move_to_trash(
            &self,
            path: &Path,
        ) -> Result<
            quickthorn_platform::trash::TrashMoveOutcome,
            quickthorn_platform::trash::TrashError,
        > {
            self.inner.move_to_trash(path)
        }

        fn restore(
            &self,
            receipt: &quickthorn_platform::trash::TrashReceipt,
        ) -> Result<(), TrashRestoreError> {
            self.inner.restore(receipt)
        }

        fn validate_restore(
            &self,
            receipt: &quickthorn_platform::trash::TrashReceipt,
        ) -> Result<(), TrashRestoreError> {
            self.inner.validate_restore(receipt)
        }

        fn restore_item(
            &self,
            item: &quickthorn_platform::trash::TrashItemRef,
            target: &quickthorn_platform::trash::TrashRestoreTarget,
        ) -> Result<quickthorn_platform::trash::TrashRestoreOutcome, TrashRestoreError> {
            self.inner.restore_item(item, target)
        }

        fn validate_restore_item(
            &self,
            item: &quickthorn_platform::trash::TrashItemRef,
            target: &quickthorn_platform::trash::TrashRestoreTarget,
        ) -> Result<PathBuf, TrashRestoreError> {
            self.inner.validate_restore_item(item, target)
        }

        fn purge_item(
            &self,
            item: &quickthorn_platform::trash::TrashItemRef,
        ) -> Result<(), quickthorn_platform::trash::TrashPurgeError> {
            let result = self.inner.purge_item(item);
            if let Some(tx) = self.first_done_tx.lock().unwrap().take() {
                let _ = tx.send(());
                if let Some(rx) = self.release_second_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
            }
            result
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let journal_path = tmp.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let trash = Arc::new(FakeTrash::new());

    let k0 = trash.seed_item(
        FakeSeedItem::virtual_file("first.txt", b"1".to_vec())
            .with_original_path(PathBuf::from("/p/first.txt"))
            .with_deleted_at(1_700_000_010),
    );
    let k1 = trash.seed_item(
        FakeSeedItem::virtual_file("second.txt", b"2".to_vec())
            .with_original_path(PathBuf::from("/p/second.txt"))
            .with_deleted_at(1_700_000_020),
    );
    let k2 = trash.seed_item(
        FakeSeedItem::virtual_file("third.txt", b"3".to_vec())
            .with_original_path(PathBuf::from("/p/third.txt"))
            .with_deleted_at(1_700_000_030),
    );
    let all = list_fake(&trash);
    let r0 = all.iter().find(|i| i.key == k0).unwrap().to_ref();
    let r1 = all.iter().find(|i| i.key == k1).unwrap().to_ref();
    let r2 = all.iter().find(|i| i.key == k2).unwrap().to_ref();

    // First session: submit a real 3-item purge job, pause right after item 0
    // runs so item 0 checkpoints and the job stops cleanly before item 1, then
    // drop the engine to simulate process stop.
    let job_id = {
        let (done_tx, done_rx) = mpsc::channel();
        let (rel_tx, rel_rx) = mpsc::channel();
        let gated = Arc::new(PauseAfterFirstPurge {
            inner: trash.clone(),
            first_done_tx: std::sync::Mutex::new(Some(done_tx)),
            release_second_rx: std::sync::Mutex::new(Some(rel_rx)),
        });
        let journal = Journal::open(&journal_path).expect("open journal");
        let engine = Engine::open(vfs.clone(), journal, |_| {})
            .expect("open engine")
            .with_trash(gated);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::TrashPurge {
                    items: vec![r0.clone(), r1.clone(), r2.clone()],
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit purge");
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("item 0 must execute");
        engine.pause(id).expect("pause after item 0");
        let _ = rel_tx.send(());
        let paused = wait_for(&engine, id, |s| s.state == JobState::Paused);
        assert_eq!(paused.progress.items_done, 1);
        assert_eq!(trash.purge_call_count(), 1);
        id
    };

    // Before reopening, externally replace item 1's identity behind the same key.
    assert!(trash.replace_item_externally(
        &k1,
        FakeSeedItem::virtual_file("second.txt", b"2-new".to_vec())
            .with_original_path(PathBuf::from("/p/second.txt"))
            .with_deleted_at(1_700_000_999),
    ));

    // Reopen engine on the journal: job is recovered awaiting resume.
    let journal = Journal::open(&journal_path).expect("reopen journal");
    let engine = Engine::open(vfs, journal, |_| {})
        .expect("reopen engine")
        .with_trash(trash.clone());
    let recovered = engine.job(job_id).expect("recovered job");
    assert!(recovered.awaiting_resume);
    assert_eq!(recovered.progress.items_done, 1);

    engine.resume_recovered_job(job_id).expect("resume");
    let settled = wait_for(&engine, job_id, |s| s.state.is_terminal());

    assert_eq!(settled.state, JobState::CompletedWithErrors);
    assert_eq!(settled.progress.items_done, 3);
    assert_eq!(settled.failure_count, 1);
    // Item 0 was already checkpointed (1 call before stop), so resume must only call
    // purge_item for items 1 and 2 (total = 3, never 4).
    assert_eq!(
        trash.purge_call_count(),
        3,
        "completed item 0 must not be attempted again"
    );

    let failures = engine.failures(job_id, 0, 10).expect("failures");
    assert_eq!(failures.failures.len(), 1);
    assert_eq!(
        failures.failures[0].trash_failure,
        Some(TrashItemFailureKind::MissingOrSpent),
        "re-verified identity mismatch must fail as MissingOrSpent"
    );

    // Item 1 (the replaced entry) must still be untouched in trash; item 2 is purged.
    let remaining = list_fake(&trash);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].key, k1);
    assert_eq!(remaining[0].deleted_at_secs, Some(1_700_000_999));

    // Reopening the terminal journal preserves the typed failure classification.
    drop(engine);
    let reopened = Engine::open(
        Arc::new(FakeVfs::builder().build()),
        Journal::open(&journal_path).expect("reopen terminal journal"),
        |_| {},
    )
    .expect("reopen terminal engine")
    .with_trash(trash);
    let recovered_failures = reopened
        .failures(job_id, 0, 10)
        .expect("recovered failures");
    assert_eq!(recovered_failures.failures.len(), 1);
    assert_eq!(
        recovered_failures.failures[0].trash_failure,
        Some(TrashItemFailureKind::MissingOrSpent)
    );
}

#[test]
fn restore_and_purge_use_trash_port_and_never_call_vfs_delete_or_rename() {
    use quickthorn_vfs::{ListOptions, StagingTag, VfsError, VfsProvider};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct CountingVfs {
        inner: Arc<FakeVfs>,
        deletes: AtomicU64,
        renames: AtomicU64,
    }

    impl VfsProvider for CountingVfs {
        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            self.inner.capabilities()
        }
        fn list(
            &self,
            path: &VPath,
            opts: ListOptions,
        ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
            self.inner.list(path, opts)
        }
        fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
            self.inner.metadata(path)
        }
        fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
            self.inner.read(path)
        }
        fn write(
            &self,
            path: &VPath,
            opts: quickthorn_vfs::WriteOptions,
        ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
            self.inner.write(path, opts)
        }
        fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<(), VfsError> {
            self.inner.discard_incomplete(dest, tag)
        }
        fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
            self.inner.mkdir(path)
        }
        fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
            self.deletes.fetch_add(1, Ordering::Relaxed);
            self.inner.delete(path, mode)
        }
        fn rename(
            &self,
            from: &VPath,
            to: &VPath,
            opts: quickthorn_vfs::RenameOptions,
        ) -> Result<(), VfsError> {
            self.renames.fetch_add(1, Ordering::Relaxed);
            self.inner.rename(from, to, opts)
        }
        fn watch(&self, path: &VPath) -> Result<quickthorn_vfs::WatchStream, VfsError> {
            self.inner.watch(path)
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let vfs = Arc::new(CountingVfs {
        inner: Arc::new(FakeVfs::builder().build()),
        deletes: AtomicU64::new(0),
        renames: AtomicU64::new(0),
    });
    let trash = Arc::new(FakeTrash::new());
    let k_restore = trash.seed_item(
        FakeSeedItem::virtual_file("restore-me.txt", b"restored".to_vec())
            .with_original_path(root.join("restore-me.txt")),
    );
    let k_purge = trash.seed_item(
        FakeSeedItem::virtual_file("purge-me.txt", b"purged".to_vec())
            .with_original_path(root.join("purge-me.txt")),
    );
    let all = list_fake(&trash);
    let restore_ref = all.iter().find(|i| i.key == k_restore).unwrap().to_ref();
    let purge_ref = all.iter().find(|i| i.key == k_purge).unwrap().to_ref();

    let engine = Engine::new(vfs.clone(), |_| {}).with_trash(trash.clone());

    let restore_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![restore_ref],
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit restore");
    let restore_done = wait_for(&engine, restore_job, |s| s.state.is_terminal());
    assert_eq!(restore_done.state, JobState::Completed);

    let purge_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashPurge {
                items: vec![purge_ref],
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit purge");
    let purge_done = wait_for(&engine, purge_job, |s| s.state.is_terminal());
    assert_eq!(purge_done.state, JobState::Completed);

    assert_eq!(trash.restore_call_count(), 1);
    assert_eq!(trash.purge_call_count(), 1);
    assert_eq!(
        vfs.deletes.load(Ordering::Relaxed),
        0,
        "must never call VfsProvider::delete"
    );
    assert_eq!(
        vfs.renames.load(Ordering::Relaxed),
        0,
        "must never call VfsProvider::rename"
    );
}

#[test]
fn restore_and_purge_publish_undo_barriers_without_skipping_older_undo() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let journal_path = tmp.path().join("undo-barrier.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let trash = Arc::new(FakeTrash::new());

    let k1 = trash.seed_item(
        FakeSeedItem::virtual_file("one.txt", b"1".to_vec())
            .with_original_path(root.join("one.txt")),
    );
    let k2 = trash.seed_item(
        FakeSeedItem::virtual_file("two.txt", b"2".to_vec())
            .with_original_path(root.join("two.txt")),
    );
    let all = list_fake(&trash);
    let r1 = all.iter().find(|i| i.key == k1).unwrap().to_ref();
    let r2 = all.iter().find(|i| i.key == k2).unwrap().to_ref();

    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open_with_provider_identity(
        vfs.clone(),
        quickthorn_ops::ProviderIdentity::new("fake:trash-barrier-test"),
        journal,
        |_| {},
    )
    .expect("open engine")
    .with_trash(trash);

    // 1. Arm undo with a reversible create-file job.
    let create_job = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/keep-me.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit create");
    assert_eq!(engine.wait_terminal(create_job), Some(JobState::Completed));
    assert!(
        matches!(
            engine.undo_status(),
            quickthorn_ops::EngineUndoStatus::Ready(_)
        ),
        "expected Ready undo after create, got {:?}",
        engine.undo_status()
    );

    // 2. Restore from Trash replaces Undo with the restore barrier.
    let restore_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![r1],
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit restore");
    assert_eq!(engine.wait_terminal(restore_job), Some(JobState::Completed));
    match engine.undo_status() {
        quickthorn_ops::EngineUndoStatus::Unavailable(desc) => {
            assert_eq!(desc.origin(), quickthorn_ops::UndoOrigin::TrashRestore);
            assert_eq!(
                desc.reason(),
                quickthorn_ops::TRASH_RESTORE_UNDO_BARRIER_REASON
            );
        }
        other => panic!("expected Unavailable undo barrier after restore, got {other:?}"),
    }
    let err = engine
        .submit_undo()
        .expect_err("undo must refuse after restore");
    assert!(matches!(
        err,
        quickthorn_ops::OpsError::Undo(quickthorn_ops::UndoSubmitError::Unavailable { ref reason })
            if reason == quickthorn_ops::TRASH_RESTORE_UNDO_BARRIER_REASON
    ));
    use quickthorn_vfs::VfsProvider as _;
    assert!(
        vfs.metadata(&vp("/keep-me.txt")).is_ok(),
        "undo barrier must not skip back to remove earlier created file"
    );

    // 3. Arm undo again, then purge from Trash -> replaces Undo with purge barrier.
    let create_job2 = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/keep-me-too.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit create 2");
    assert_eq!(engine.wait_terminal(create_job2), Some(JobState::Completed));
    assert!(
        matches!(
            engine.undo_status(),
            quickthorn_ops::EngineUndoStatus::Ready(_)
        ),
        "expected Ready undo after create 2, got {:?}",
        engine.undo_status()
    );

    let purge_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashPurge { items: vec![r2] },
            ConflictPolicy::Fail,
        ))
        .expect("submit purge");
    assert_eq!(engine.wait_terminal(purge_job), Some(JobState::Completed));
    match engine.undo_status() {
        quickthorn_ops::EngineUndoStatus::Unavailable(desc) => {
            assert_eq!(desc.origin(), quickthorn_ops::UndoOrigin::TrashPurge);
            assert_eq!(
                desc.reason(),
                quickthorn_ops::TRASH_PURGE_UNDO_BARRIER_REASON
            );
        }
        other => panic!("expected Unavailable undo barrier after purge, got {other:?}"),
    }
    let err2 = engine
        .submit_undo()
        .expect_err("undo must refuse after purge");
    assert!(matches!(
        err2,
        quickthorn_ops::OpsError::Undo(quickthorn_ops::UndoSubmitError::Unavailable { ref reason })
            if reason == quickthorn_ops::TRASH_PURGE_UNDO_BARRIER_REASON
    ));
    assert!(
        vfs.metadata(&vp("/keep-me-too.txt")).is_ok(),
        "purge undo barrier must not skip back to earlier action"
    );
}

#[test]
fn restoring_item_from_trash_view_spends_earlier_undo_receipt() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let file = root.join("receipt-target.txt");
    std::fs::write(&file, b"exact-bytes").expect("write");

    let provider = Arc::new(LocalProvider::new(root.clone()));
    let trash = Arc::new(FakeTrash::new());

    // Trash with FakeTrash to get an exact undo receipt.
    let receipt = match trash.move_to_trash(&file).expect("move to trash") {
        quickthorn_platform::trash::TrashMoveOutcome::Restorable(r) => r,
        other => panic!("expected Restorable receipt, got {other:?}"),
    };
    let item_ref = list_fake(&trash).into_iter().next().expect("item").to_ref();

    // Restore that same item through the Trash view job (`JobRequest::TrashRestore`).
    let engine = Engine::new(provider.clone(), |_| {}).with_trash(trash.clone());
    let restore_job = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![item_ref],
                destination: TrashRestoreDestination::OriginalPath,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit restore");
    assert_eq!(
        wait_for(&engine, restore_job, |s| s.state.is_terminal()).state,
        JobState::Completed
    );
    assert_eq!(
        std::fs::read(&file).expect("restored bytes"),
        b"exact-bytes"
    );

    // Invoking the earlier receipt must now refuse as MissingOrSpent and leave
    // the restored file untouched.
    assert!(matches!(
        trash.validate_restore(&receipt),
        Err(TrashRestoreError::MissingOrSpent { .. })
    ));
    assert!(matches!(
        trash.restore(&receipt),
        Err(TrashRestoreError::MissingOrSpent { .. })
    ));
    assert_eq!(
        std::fs::read(&file).expect("unchanged bytes"),
        b"exact-bytes"
    );
}

#[test]
fn malformed_trash_journal_item_without_payload_is_refused() {
    for action in ["TrashRestore", "TrashPurge"] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("bad-trash-item.jsonl");
        let content = format!(
            concat!(
                "{{\"Version\":14}}\n",
                "{{\"Submitted\":{{\"deferred_scan\":false,\"job\":1,\"request\":{{\"TrashPurge\":{{\"items\":[]}}}},\"conflict\":\"Fail\",\"error\":\"Continue\"}}}}\n",
                "{{\"Item\":{{\"job\":1,\"action\":\"{action}\",\"source\":null,\"target\":{{\"segments\":[\"victim.txt\"],\"exact\":true}},\"bytes\":0,\"guarded\":false,\"is_dir\":false}}}}\n",
                "{{\"Planned\":{{\"job\":1}}}}\n"
            ),
            action = action
        );
        std::fs::write(&path, content).expect("write malformed journal");
        let err =
            quickthorn_ops::replay(&path).expect_err("missing trash payload must fail closed");
        assert!(
            err.to_string().contains("without its required payload"),
            "unexpected journal error for {action}: {err}"
        );
    }
}

#[test]
fn automatic_rename_refuses_unsafe_traversal_or_separator_display_name() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let nested = root.join("dest");
    std::fs::create_dir_all(&nested).expect("mkdir dest");

    // Seed a malicious item whose native name contains a path traversal.
    let trash = Arc::new(FakeTrash::new());
    let key = trash.seed_item(
        FakeSeedItem::virtual_file("../escape.txt", b"payload".to_vec())
            .with_original_path(nested.join("innocent.txt")),
    );
    // Force a collision so ConflictPolicy::Rename runs its auto-suffix loop.
    trash.inject_restore_error(
        &key,
        TrashRestoreError::Collision {
            path: nested.join("innocent.txt").display().to_string(),
        },
    );
    let item_ref = list_fake(&trash).into_iter().next().expect("item").to_ref();

    let provider = Arc::new(LocalProvider::new(root.clone()));
    let engine = Engine::new(provider, |_| {}).with_trash(trash);
    let job_id = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![item_ref],
                destination: TrashRestoreDestination::Folder(vp("/dest")),
            },
            ConflictPolicy::Rename,
        ))
        .expect("submit");
    let summary = wait_for(&engine, job_id, |s| s.state.is_terminal());
    assert_eq!(summary.failure_count, 1);
    assert!(
        !root.join("escape (2).txt").exists(),
        "unsafe traversal name must never write outside destination folder"
    );
}

#[test]
fn ask_error_policy_preserves_trash_barrier_reason_and_allows_before_mutation_retry() {
    use quickthorn_vfs::{ListOptions, StagingTag, VfsError, VfsProvider};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FailOsPathOnSecondCall {
        inner: Arc<LocalProvider>,
        calls: AtomicUsize,
    }

    impl VfsProvider for FailOsPathOnSecondCall {
        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            self.inner.capabilities()
        }
        fn list(
            &self,
            path: &VPath,
            opts: ListOptions,
        ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
            self.inner.list(path, opts)
        }
        fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
            self.inner.metadata(path)
        }
        fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
            self.inner.read(path)
        }
        fn write(
            &self,
            path: &VPath,
            opts: quickthorn_vfs::WriteOptions,
        ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
            self.inner.write(path, opts)
        }
        fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<(), VfsError> {
            self.inner.discard_incomplete(dest, tag)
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
            self.inner.rename(from, to, opts)
        }
        fn watch(&self, path: &VPath) -> Result<quickthorn_vfs::WatchStream, VfsError> {
            self.inner.watch(path)
        }
        fn to_os_path(&self, path: &VPath) -> Result<PathBuf, VfsError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 1 {
                return Err(VfsError::Io {
                    message: "transient path resolution failure".to_owned(),
                });
            }
            self.inner.to_os_path(path)
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let dest = root.join("out");
    std::fs::create_dir_all(&dest).expect("mkdir out");

    let journal_path = tmp.path().join("ask-policy.jsonl");
    let trash = Arc::new(FakeTrash::new());
    let k_missing = trash.seed_item(
        FakeSeedItem::virtual_file("gone.txt", b"gone".to_vec())
            .with_original_path(root.join("gone.txt")),
    );
    let k_ok = trash.seed_item(
        FakeSeedItem::virtual_file("ok.txt", b"ok".to_vec())
            .with_original_path(root.join("ok.txt")),
    );
    let all = list_fake(&trash);
    let r_missing = all.iter().find(|i| i.key == k_missing).unwrap().to_ref();
    let r_ok = all.iter().find(|i| i.key == k_ok).unwrap().to_ref();
    assert!(trash.remove_item_externally(&k_missing));

    // (a) ErrorPolicy::Ask with a MissingOrSpent failure still publishes the
    // canonical trash restore barrier reason (not "failed attempt has unknown public effects").
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = Engine::open_with_provider_identity(
        vfs,
        quickthorn_ops::ProviderIdentity::new("fake:ask-barrier"),
        Journal::open(&journal_path).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
    .with_trash(trash);

    let ask_job = engine
        .submit(
            JobSpec::new(
                JobRequest::TrashRestore {
                    items: vec![r_missing, r_ok],
                    destination: TrashRestoreDestination::OriginalPath,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(quickthorn_ops::ErrorPolicy::Ask),
        )
        .expect("submit ask");
    let parked = wait_for(&engine, ask_job, |s| s.state == JobState::AwaitingDecision);
    engine
        .resolve_failure_observed(
            ask_job,
            quickthorn_ops::FailureDecision::Skip,
            Some(parked.generation),
        )
        .expect("skip missing");
    assert_eq!(
        engine.wait_terminal(ask_job),
        Some(JobState::CompletedWithErrors)
    );
    match engine.undo_status() {
        quickthorn_ops::EngineUndoStatus::Unavailable(desc) => {
            assert_eq!(desc.origin(), quickthorn_ops::UndoOrigin::TrashRestore);
            assert_eq!(
                desc.reason(),
                quickthorn_ops::TRASH_RESTORE_UNDO_BARRIER_REASON
            );
        }
        other => panic!("expected TrashRestore undo barrier under Ask, got {other:?}"),
    }

    // (b) BeforeMutation failure on to_os_path exposes Retry as Available and succeeds on retry.
    let trash2 = Arc::new(FakeTrash::new());
    let k_retry = trash2.seed_item(
        FakeSeedItem::virtual_file("retry.txt", b"retried".to_vec())
            .with_original_path(root.join("retry.txt")),
    );
    let r_retry = list_fake(&trash2)
        .into_iter()
        .find(|i| i.key == k_retry)
        .expect("retry item")
        .to_ref();
    let flaky = Arc::new(FailOsPathOnSecondCall {
        inner: Arc::new(LocalProvider::new(root.clone())),
        calls: AtomicUsize::new(0),
    });
    let engine_retry = Engine::new(flaky, |_| {}).with_trash(trash2);
    let retry_job = engine_retry
        .submit(
            JobSpec::new(
                JobRequest::TrashRestore {
                    items: vec![r_retry],
                    destination: TrashRestoreDestination::Folder(vp("/out")),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(quickthorn_ops::ErrorPolicy::Ask),
        )
        .expect("submit retry job");
    let parked_retry = wait_for(&engine_retry, retry_job, |s| {
        s.state == JobState::AwaitingDecision
    });
    let Some(ParkedDecisions::Failure(decisions)) = &parked_retry.decisions else {
        panic!(
            "expected Failure decisions, got {:?}",
            parked_retry.decisions
        );
    };
    assert_eq!(
        decisions.retry,
        DecisionAvailability::Available,
        "BeforeMutation to_os_path failure on TrashRestore must allow Retry"
    );
    engine_retry
        .resolve_failure_observed(
            retry_job,
            quickthorn_ops::FailureDecision::Retry,
            Some(parked_retry.generation),
        )
        .expect("retry");
    assert_eq!(
        engine_retry.wait_terminal(retry_job),
        Some(JobState::Completed)
    );
    assert_eq!(
        std::fs::read(dest.join("retry.txt")).expect("retried"),
        b"retried"
    );
}

#[test]
fn journal_compaction_preserves_recreated_parents_and_trash_failure_kinds() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let journal_path = tmp.path().join("compact-trash.jsonl");

    let provider = Arc::new(LocalProvider::new(root.clone()));
    let trash = Arc::new(FakeTrash::new());
    let k_ok = trash.seed_item(
        FakeSeedItem::virtual_file("notes.txt", b"compact-ok".to_vec())
            .with_original_path(root.join("p1").join("p2").join("notes.txt")),
    );
    let k_gone = trash.seed_item(
        FakeSeedItem::virtual_file("gone.txt", b"gone".to_vec())
            .with_original_path(root.join("gone.txt")),
    );
    let all = list_fake(&trash);
    let r_ok = all.iter().find(|i| i.key == k_ok).unwrap().to_ref();
    let r_gone = all.iter().find(|i| i.key == k_gone).unwrap().to_ref();
    assert!(trash.remove_item_externally(&k_gone));

    let job_id = {
        let engine = Engine::open(
            provider.clone(),
            Journal::open(&journal_path).expect("open journal"),
            |_| {},
        )
        .expect("open engine")
        .with_trash(trash.clone());
        let id = engine
            .submit(JobSpec::new(
                JobRequest::TrashRestore {
                    items: vec![r_ok, r_gone],
                    destination: TrashRestoreDestination::OriginalPath,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit restore");
        assert_eq!(
            engine.wait_terminal(id),
            Some(JobState::CompletedWithErrors)
        );
        id
    };

    // Compact the journal so the finished TrashRestore job becomes a Retired record.
    let compacted = Journal::open(&journal_path)
        .expect("open for compact")
        .compact()
        .expect("compact");
    assert!(
        compacted,
        "finished trash-restore job should compact to Retired"
    );
    let text = std::fs::read_to_string(&journal_path).expect("read compacted journal");
    assert!(
        text.contains("\"Retired\""),
        "expected Retired record: {text}"
    );

    // Reopen from the compacted journal and assert recreated_parents and trash_failure survived.
    let reopened = Engine::open(
        provider,
        Journal::open(&journal_path).expect("reopen compacted"),
        |_| {},
    )
    .expect("reopen engine")
    .with_trash(trash);
    let summary = reopened.job(job_id).expect("retired job");
    assert_eq!(
        summary.recreated_parents.len(),
        2,
        "compacted Retired record must preserve recreated_parents: {:?}",
        summary.recreated_parents
    );
    let failures = reopened.failures(job_id, 0, 10).expect("retired failures");
    assert_eq!(failures.failures.len(), 1);
    assert_eq!(
        failures.failures[0].trash_failure,
        Some(TrashItemFailureKind::MissingOrSpent),
        "compacted Retired record must preserve TrashItemFailureKind"
    );
}

#[test]
fn restore_rename_validates_candidate_under_mounted_provider() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let dst = root.join("recovered");
    std::fs::create_dir_all(&dst).expect("mkdir");
    std::fs::write(dst.join("doc.txt"), b"existing").expect("seed collider");

    let mut table = quickthorn_vfs::MountTable::new();
    table.mount(vp("/disk"), Arc::new(LocalProvider::new(root.clone())));
    let provider = Arc::new(quickthorn_vfs::MountedProvider::new(table));

    let trash = Arc::new(FakeTrash::new());
    let key = trash.seed_item(
        FakeSeedItem::virtual_file("doc.txt", b"from-trash".to_vec())
            .with_original_path(root.join("doc.txt")),
    );
    let item_ref = list_fake(&trash)
        .into_iter()
        .find(|i| i.key == key)
        .expect("seeded")
        .to_ref();

    let engine = Engine::new(provider, |_| {}).with_trash(trash);
    let job = engine
        .submit(JobSpec::new(
            JobRequest::TrashRestore {
                items: vec![item_ref],
                destination: TrashRestoreDestination::Folder(vp("/disk/recovered")),
            },
            ConflictPolicy::Rename,
        ))
        .expect("submit restore rename");
    let done = wait_for(&engine, job, |s| s.state.is_terminal());
    assert_eq!(done.state, JobState::Completed);
    assert_eq!(
        std::fs::read(dst.join("doc.txt")).expect("read existing"),
        b"existing"
    );
    assert_eq!(
        std::fs::read(dst.join("doc (2).txt")).expect("read renamed"),
        b"from-trash"
    );
}
