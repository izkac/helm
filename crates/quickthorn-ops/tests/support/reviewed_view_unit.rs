#![allow(clippy::unwrap_used)] // Windows-only journal recovery fixtures.

use std::fs;
use std::sync::Arc;

use quickthorn_api::{ConflictPolicy, JobId, JobState};
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath, VfsProvider};

use super::{replay, ItemOutcome, Journal};
use crate::{
    EffectPath, Engine, EngineUndoStatus, JobRequest, JobSpec, PlanItem, ProviderIdentity,
    RelocationIdentity, UndoEffect, UndoOrigin, UndoReceipt,
};

fn path(name: &str) -> VPath {
    VPath::parse(name).unwrap()
}

fn finished_prefix(
    tagged: bool,
    newer_ready: Option<bool>,
    compact: bool,
) -> (tempfile::TempDir, Engine) {
    let temp = tempfile::tempdir().unwrap();
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(LocalProvider::new(temp.path().to_path_buf())),
    );
    let provider = Arc::new(MountedProvider::new(mounts));
    let owner = ProviderIdentity::new(provider.stable_undo_identity().unwrap());
    let file = temp.path().join("queue.jsonl");
    let mut journal = Journal::open(&file).unwrap();
    let a = path("/a");
    let moved = path("/a-moved");
    let candidates = [(a.clone(), moved.clone()), (path("/b"), path("/b-moved"))];
    let items = candidates
        .iter()
        .map(|(from, to)| PlanItem::move_entry(from.clone(), to.clone(), 0).as_directory())
        .collect::<Vec<_>>();
    for folder in ["a", "b", "newer"] {
        fs::create_dir(temp.path().join(folder)).unwrap();
    }
    let proof =
        RelocationIdentity::new(provider.capture_directory_relocation_identity(&a).unwrap())
            .unwrap();
    let spec = JobSpec::new(
        JobRequest::MultiRename {
            pairs: candidates.into(),
        },
        ConflictPolicy::Fail,
    );
    let older = JobId::new(1);
    journal
        .submitted_reviewed(older, &spec, &items, &super::ReviewedSubmission::default())
        .unwrap();
    fs::rename(temp.path().join("a"), temp.path().join("a-moved")).unwrap();
    journal
        .finished(
            older,
            0,
            ItemOutcome::Done,
            0,
            &[UndoEffect::Relocated {
                from: EffectPath::new(owner.clone(), a),
                to: EffectPath::new(owner.clone(), moved),
                identity: proof,
            }],
            &[],
            None,
        )
        .unwrap();
    if let Some(ready) = newer_ready {
        let newer = path("/newer");
        let target = path("/newer-moved");
        let proof = RelocationIdentity::new(
            provider
                .capture_directory_relocation_identity(&newer)
                .unwrap(),
        )
        .unwrap();
        journal
            .submitted(
                JobId::new(2),
                &JobRequest::Rename {
                    from: newer.clone(),
                    to: target.clone(),
                },
                ConflictPolicy::Fail,
                quickthorn_api::ErrorPolicy::Stop,
                &[PlanItem::move_entry(newer.clone(), target.clone(), 0).as_directory()],
            )
            .unwrap();
        fs::rename(temp.path().join("newer"), temp.path().join("newer-moved")).unwrap();
        journal
            .terminal(JobId::new(2), JobState::Completed, None)
            .unwrap();
        let newer = UndoReceipt::new(
            JobId::new(2),
            UndoOrigin::Rename,
            2,
            vec![UndoEffect::Relocated {
                from: EffectPath::new(owner.clone(), newer),
                to: EffectPath::new(owner.clone(), target),
                identity: proof,
            }],
        );
        if ready {
            journal.record_undo_ready(&newer).unwrap();
        } else {
            journal.record_undo_receipt(&newer).unwrap();
        }
    }
    journal.sync().unwrap();
    drop(journal);
    if tagged {
        let mut lines = fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        let review = lines
            .iter_mut()
            .find_map(|value| value.get_mut("Submitted"))
            .unwrap();
        review["preserve_reviewed_relocations"] = serde_json::Value::Bool(true);
        let mut body = lines
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        body.push('\n');
        fs::write(&file, body).unwrap();
    }
    let mut journal = Journal::open(&file).unwrap();
    if compact {
        assert!(journal.compact().unwrap());
        drop(journal);
        journal = Journal::open(&file).unwrap();
    }
    let engine = Engine::open_with_provider_identity(provider, owner, journal, |_| {}).unwrap();
    (temp, engine)
}

#[test]
fn completed_reviewed_batch_item_arms_undo_after_reopen() {
    let (temp, engine) = finished_prefix(true, None, false);
    let status = engine.undo_status();
    assert!(matches!(status, EngineUndoStatus::Ready(_)), "{status:?}");
    assert_eq!(
        engine.job(JobId::new(1)).unwrap().state,
        JobState::Cancelled
    );
    assert!(engine.resume_recovered_job(JobId::new(1)).is_err());
    let undo = engine.submit_undo().unwrap();
    assert_eq!(engine.wait(undo), Some(JobState::Completed));
    assert!(temp.path().join("a").is_dir());
    assert!(temp.path().join("b").is_dir());
    assert!(!temp.path().join("b-moved").exists());
}

#[test]
fn older_reviewed_prefix_leaves_newer_undo_available() {
    let (temp, engine) = finished_prefix(true, Some(true), false);
    let undo = engine.submit_undo().unwrap();
    assert_eq!(engine.wait(undo), Some(JobState::Completed));
    assert!(temp.path().join("a-moved").is_dir());
    assert!(temp.path().join("newer").is_dir());
}

#[test]
fn legacy_reviewed_prefix_keeps_its_original_recovery_contract() {
    let (_, engine) = finished_prefix(false, None, false);
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Empty));
    assert_eq!(
        engine.job(JobId::new(1)).unwrap().state,
        JobState::Cancelled
    );
}

#[test]
fn older_reviewed_prefix_cannot_arm_past_a_torn_newer_ready_marker() {
    for compact in [false, true] {
        let (temp, engine) = finished_prefix(true, Some(false), compact);
        let status = engine.undo_status();
        assert!(
            matches!(status, EngineUndoStatus::Empty),
            "compacted={compact}, {status:?}"
        );
        assert!(engine.submit_undo().is_err());
        assert!(temp.path().join("a-moved").is_dir());
        assert!(temp.path().join("newer-moved").is_dir());
    }
}

#[test]
fn reopen_finishes_a_return_proof_after_the_inverse_checkpoint() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("queue.jsonl");
    let mut journal = Journal::open(&file).unwrap();
    let from = path("/source");
    let to = path("/destination");
    let spec = JobSpec::new(
        JobRequest::Rename {
            from: from.clone(),
            to: to.clone(),
        },
        ConflictPolicy::Fail,
    );
    let original = JobId::new(1);
    journal
        .submitted_reviewed(
            original,
            &spec,
            &[PlanItem::move_entry(from.clone(), to.clone(), 0).as_directory()],
            &super::ReviewedSubmission {
                preserve_relocations: true,
                incarnation_seed: Some([42; 16]),
            },
        )
        .unwrap();
    let owner = ProviderIdentity::new("durable-test-provider");
    let identity = RelocationIdentity::new("durable-test-folder").unwrap();
    let forward = UndoEffect::Relocated {
        from: EffectPath::new(owner.clone(), from.clone()),
        to: EffectPath::new(owner.clone(), to.clone()),
        identity: identity.clone(),
    };
    fs::create_dir(temp.path().join("destination")).unwrap();
    let receipt = crate::ManagedRelocation {
        digest: [3; 32],
        restore_generation: None,
    };
    let undo = UndoReceipt::new(
        original,
        UndoOrigin::Rename,
        original.get(),
        vec![forward.clone()],
    );
    journal
        .finished_managed_relocation(original, 0, 0, &[forward], &[], &receipt)
        .unwrap();
    journal
        .terminal(original, JobState::Completed, Some(1))
        .unwrap();
    journal.record_undo_ready(&undo).unwrap();
    let reverse = JobId::new(2);
    let item = crate::ReversePlanItem::Relocate {
        source: EffectPath::new(owner.clone(), to.clone()),
        destination: EffectPath::new(owner, from.clone()),
        identity,
        guard_tag: quickthorn_vfs::UndoBackupTag::new("durable-test-inverse").unwrap(),
    };
    journal
        .submitted_reverse(reverse, original, &[item])
        .unwrap();
    journal.record_undo_spent(&undo).unwrap();
    fs::rename(temp.path().join("destination"), temp.path().join("source")).unwrap();
    journal.finished_reverse(reverse, 0, true).unwrap();
    journal
        .terminal(reverse, JobState::Completed, Some(1))
        .unwrap();
    assert!(!journal
        .managed_proofs()
        .unwrap()
        .returned(&from, &to, &receipt));
    drop(journal);

    let proofs = temp.path().join(".quickthorn-managed-receipt-proofs");
    let incarnation = fs::read_dir(proofs)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let proof = fs::read_dir(incarnation)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let blocked = proof.with_extension("tmp");
    fs::create_dir(&blocked).unwrap();
    // Past the default 90-day History age limit.
    let after_retention = Some(1 + 90 * 86_400);
    let mut reopened = Journal::open_at(&file, after_retention).unwrap();
    assert!(!reopened
        .managed_proofs()
        .unwrap()
        .returned(&from, &to, &receipt));
    assert!(reopened.compact().is_err());
    assert!(reopened.read_text_for_test().contains("ReverseItem"));
    fs::remove_dir(blocked).unwrap();
    drop(reopened);

    let mut reopened = Journal::open_at(&file, after_retention).unwrap();
    assert!(reopened
        .managed_proofs()
        .unwrap()
        .returned(&from, &to, &receipt));
    reopened.history_dismissed(&[reverse.get()]).unwrap();
    reopened.compact_at(after_retention).unwrap();
    drop(reopened);
    let reopened = Journal::open_at(&file, after_retention).unwrap();
    assert!(reopened
        .managed_proofs()
        .unwrap()
        .returned(&from, &to, &receipt));
    assert!(replay(&file).unwrap().jobs.is_empty());
    assert!(temp.path().join("source").is_dir());
}

#[test]
fn queue_incarnation_survives_compaction_and_distinguishes_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("queue.jsonl");
    let mut journal = Journal::open(&file).unwrap();
    let from = path("/source");
    let to = path("/destination");
    let spec = JobSpec::new(
        JobRequest::Rename {
            from: from.clone(),
            to: to.clone(),
        },
        ConflictPolicy::Fail,
    );
    let item = PlanItem::move_entry(from, to, 0).as_directory();
    let first = [14; 16];
    for (number, seed) in [(1, first), (2, [25; 16])] {
        let job = JobId::new(number);
        journal
            .submitted_reviewed(
                job,
                &spec,
                std::slice::from_ref(&item),
                &super::ReviewedSubmission {
                    preserve_relocations: false,
                    incarnation_seed: Some(seed),
                },
            )
            .unwrap();
        journal.terminal(job, JobState::Cancelled, None).unwrap();
        assert_eq!(journal.incarnation(), Some(first));
    }
    assert!(journal.compact().unwrap());
    drop(journal);
    assert_eq!(Journal::open(&file).unwrap().incarnation(), Some(first));
    fs::rename(&file, temp.path().join("old.jsonl")).unwrap();
    let replacement = Journal::open(&file).unwrap();
    assert_eq!(replacement.incarnation(), None);

    let old = temp.path().join("old.jsonl");
    let mut records = fs::read_to_string(&old)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let last = records
        .iter_mut()
        .filter_map(|record| record.get_mut("Retired"))
        .last()
        .unwrap();
    last["queue_incarnation"] = serde_json::json!([25; 16].to_vec());
    let mut body = records
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    body.push('\n');
    fs::write(&old, body).unwrap();
    let mut inconsistent = Journal::open(&old).unwrap();
    assert_eq!(inconsistent.incarnation(), None);
    assert!(!inconsistent.compact().unwrap());
}

#[test]
fn clearing_the_last_history_row_retains_the_queue_incarnation() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("queue.jsonl");
    let mut journal = Journal::open(&file).unwrap();
    let from = path("/source");
    let to = path("/destination");
    let spec = JobSpec::new(
        JobRequest::Rename {
            from: from.clone(),
            to: to.clone(),
        },
        ConflictPolicy::Fail,
    );
    let job = JobId::new(1);
    let seed = [14; 16];
    journal
        .submitted_reviewed(
            job,
            &spec,
            &[PlanItem::move_entry(from, to, 0).as_directory()],
            &super::ReviewedSubmission {
                preserve_relocations: false,
                incarnation_seed: Some(seed),
            },
        )
        .unwrap();
    journal.terminal(job, JobState::Completed, None).unwrap();
    journal.history_dismissed(&[job.get()]).unwrap();
    drop(journal);

    drop(Journal::open(&file).unwrap());
    let reopened = Journal::open(&file).unwrap();
    assert_eq!(reopened.incarnation(), Some(seed));
    let recovered = replay(&file).unwrap();
    assert!(recovered.jobs.is_empty());
    assert_eq!(recovered.last_id, job.get());
}
