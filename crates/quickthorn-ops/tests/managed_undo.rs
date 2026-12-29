//! Managed folder moves on the undo and redo stacks. A step whose job holds
//! the managed proof of its move is undoable only as the newest entry, and
//! never redoable, so its managed receipt is never bypassed.

#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use quickthorn_api::JobId;
use quickthorn_ops::{
    execute, ConflictPolicy, Engine, EngineUndoEntry, EngineUndoStatus, Executed, ItemMutation,
    JobRequest, JobSpec, JobState, Journal, ManagedRelocation, OpsError, PlanItem,
    ProviderIdentity, UndoSubmitError,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{VPath, VfsProvider};

const BURIED_REASON: &str = "Managed folder cleanup can be undone only as the latest step; apply or restore it again from Managed Folders";
const REDO_REASON: &str =
    "Redo is not available for managed folder cleanup; apply it again from Managed Folders";

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn open(vfs: &Arc<FakeVfs>, journal: &Path) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:managed-undo"),
        Journal::open(journal).expect("open journal"),
        |_| {},
    )
    .expect("open durable engine")
}

fn run(engine: &Engine, request: JobRequest) -> JobId {
    let job = engine
        .submit(JobSpec::new(request, ConflictPolicy::Fail))
        .expect("submit job");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    job
}

fn undo(engine: &Engine) {
    let reverse = engine.submit_undo().expect("submit undo");
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
}

fn exists(vfs: &dyn VfsProvider, target: &str) -> bool {
    vfs.metadata_no_follow(&path(target)).is_ok()
}

/// `(job, ready)` newest first.
fn undo_stack(engine: &Engine) -> Vec<(JobId, bool)> {
    engine
        .undo_stack_summary()
        .into_iter()
        .map(|entry| match entry {
            EngineUndoEntry::Ready(descriptor) => (descriptor.source_job_id(), true),
            EngineUndoEntry::Unavailable(descriptor) => (descriptor.source_job_id(), false),
        })
        .collect()
}

/// The guarded move a managed apply or restore runs, reported with its receipt.
fn managed_move(
    context: &quickthorn_ops::ItemContext<'_>,
    item: &PlanItem,
    receipt: &ManagedRelocation,
) -> Executed {
    match execute(item, context) {
        Executed::Done { bytes, mutations } => Executed::Done {
            bytes,
            mutations: mutations
                .into_iter()
                .map(|mutation| match mutation {
                    ItemMutation::Relocated { from, to, identity } => {
                        ItemMutation::ManagedRelocated {
                            from,
                            to,
                            identity,
                            receipt: receipt.clone(),
                        }
                    }
                    other => other,
                })
                .collect(),
        },
        other => other,
    }
}

fn rename_spec(from: &VPath, to: &VPath) -> JobSpec {
    JobSpec::new(
        JobRequest::Rename {
            from: from.clone(),
            to: to.clone(),
        },
        ConflictPolicy::Fail,
    )
}

#[test]
fn an_undone_managed_relocation_arms_unavailable_redo_and_lets_its_receipt_retire() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(FakeVfs::builder().dir("/kept").dir("/quarantine").build());
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let (from, to) = (path("/kept"), path("/quarantine/kept"));
    let receipt = ManagedRelocation {
        digest: [7; 32],
        restore_generation: None,
    };
    let managed = receipt.clone();
    let item = PlanItem::move_entry(from.clone(), to.clone(), 0).as_directory();
    let applied = engine
        .submit_reviewed_batch(
            rename_spec(&from, &to),
            vec![item],
            [9; 16],
            move |context, item| managed_move(context, item, &managed),
        )
        .expect("submit managed move");
    assert_eq!(engine.wait(applied), Some(JobState::Completed));
    undo(&engine);
    assert!(exists(&*vfs, "/kept"));

    let EngineUndoStatus::Unavailable(descriptor) = engine.redo_status() else {
        panic!("an undone managed cleanup cannot be redone");
    };
    assert_eq!(descriptor.source_job_id(), applied);
    assert_eq!(descriptor.reason(), REDO_REASON);
    assert!(
        engine.can_retire_relocation_receipt(&from, &to, &receipt, None),
        "an unavailable redo entry must not hold the managed receipt"
    );
}

#[test]
fn a_managed_restore_becomes_a_durable_barrier_once_newer_work_lands_above_it() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/old.txt", b"older step".to_vec())
            .dir("/quarantine/kept")
            .build(),
    );
    let engine = open(&vfs, &journal);
    let renamed = run(
        &engine,
        JobRequest::Rename {
            from: path("/old.txt"),
            to: path("/older.txt"),
        },
    );

    let (from, to) = (path("/quarantine/kept"), path("/kept"));
    let seed = [5; 16];
    let receipt = ManagedRelocation {
        digest: [3; 32],
        restore_generation: Some(seed),
    };
    let incarnation = Arc::new(Mutex::new(None));
    let (managed, seen) = (receipt.clone(), Arc::clone(&incarnation));
    let item = PlanItem::move_entry(from.clone(), to.clone(), 0).as_directory();
    let restored = engine
        .submit_reviewed_restore(
            rename_spec(&from, &to),
            item.clone(),
            seed,
            move |context, _, id| {
                *seen.lock().expect("incarnation lock") = Some(id);
                managed_move(context, &item, &managed)
            },
        )
        .expect("submit managed restore");
    assert_eq!(engine.wait(restored), Some(JobState::Completed));
    let owner = (
        incarnation
            .lock()
            .expect("incarnation lock")
            .expect("restore ran"),
        restored,
    );
    assert_eq!(undo_stack(&engine), vec![(restored, true), (renamed, true)]);
    assert!(
        !engine.can_retire_relocation_receipt(&from, &to, &receipt, Some(owner)),
        "the newest managed step is still undoable"
    );

    let newer = run(&engine, JobRequest::Mkdir { path: path("/new") });
    let converted = vec![(newer, true), (restored, false), (renamed, true)];
    assert_eq!(undo_stack(&engine), converted);
    assert!(
        engine.can_retire_relocation_receipt(&from, &to, &receipt, Some(owner)),
        "a barrier no longer needs the managed receipt"
    );

    undo(&engine);
    assert!(!exists(&*vfs, "/new"));
    let refused = |engine: &Engine| match engine.submit_undo().expect_err("undo must stop") {
        OpsError::Undo(UndoSubmitError::Unavailable { reason }) => reason,
        other => panic!("expected the managed barrier, got {other:?}"),
    };
    assert_eq!(refused(&engine), BURIED_REASON);
    assert!(exists(&*vfs, "/kept"), "the restored folder is untouched");
    assert!(exists(&*vfs, "/older.txt"), "the older step is untouched");
    let barrier = vec![(restored, false), (renamed, true)];
    assert_eq!(undo_stack(&engine), barrier);
    drop(engine);

    let reopened = open(&vfs, &journal);
    assert_eq!(undo_stack(&reopened), barrier);
    assert_eq!(refused(&reopened), BURIED_REASON);
    drop(reopened);

    let mut compacting = Journal::open(&journal).expect("reopen journal");
    assert!(
        compacting.compact().expect("compact journal"),
        "compaction ran"
    );
    drop(compacting);
    let compacted_engine = open(&vfs, &journal);
    assert_eq!(undo_stack(&compacted_engine), barrier);
    assert_eq!(refused(&compacted_engine), BURIED_REASON);
    assert!(exists(&*vfs, "/older.txt"));
}
