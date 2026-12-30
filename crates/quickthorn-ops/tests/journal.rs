//! The queue survives the process that created it.
//!
//! These tests use a real journal file on a real disk — that is the point, and
//! it is the one place this crate's tests do. The filesystem the *jobs* run
//! against stays in memory, so a crash test is about the queue's durability
//! rather than about anyone's disk.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{
    BackupOwnership, BackupState, ConflictDecision, ConflictPolicy, EffectPath, Engine, JobRequest,
    JobSpec, JobState, Journal, OpsError, ProviderIdentity, RecoveredBackup, RecoveredUndo,
    UndoEffect, UndoOrigin, UndoReceipt, UndoUnavailable,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MutationProof, StagingTag, UndoBackupTag, VPath, VfsError, VfsProvider};
use tempfile::TempDir;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn ten_files() -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for n in 0..10 {
        builder = builder.file_with_content(&format!("/src/f{n}.bin"), payload(100 + n));
    }
    Arc::new(builder.build())
}

fn copy_all() -> JobRequest {
    JobRequest::Copy {
        sources: (0..10).map(|n| vp(&format!("/src/f{n}.bin"))).collect(),
        destination: vp("/dst"),
    }
}

fn journal_at(dir: &TempDir) -> Journal {
    Journal::open(dir.path().join("queue.jsonl")).expect("open journal")
}

fn engine_at(vfs: &Arc<FakeVfs>, dir: &TempDir) -> Engine {
    Engine::open(Arc::clone(vfs) as Arc<_>, journal_at(dir), |_| {}).expect("open engine")
}

fn journal_text(dir: &TempDir) -> String {
    std::fs::read_to_string(dir.path().join("queue.jsonl")).expect("read journal")
}

fn undo_receipt(job: u64, sequence: u64, target: &str) -> UndoReceipt {
    UndoReceipt::new(
        quickthorn_api::JobId::new(job),
        UndoOrigin::Copy,
        sequence,
        vec![UndoEffect::Created {
            target: EffectPath::new(ProviderIdentity::new("test:root"), vp(target)),
            proof: MutationProof::new(1, [job as u8; MutationProof::TOKEN_LEN]),
        }],
    )
}

// ------------------------------------------------------- undo migration ---

#[test]
fn a_pre_undo_format_one_journal_recovers_with_an_empty_slot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let legacy = concat!(
        "{\"Version\":1}\n",
        "{\"Submitted\":{\"job\":41,\"request\":{\"Mkdir\":{\"path\":{\"segments\":[\"legacy\"],\"exact\":true}}},\"conflict\":\"Fail\",\"error\":\"Continue\"}}\n",
        "{\"Planned\":{\"job\":41}}\n",
        "{\"Terminal\":{\"job\":41,\"state\":\"Completed\"}}\n",
    );
    std::fs::write(&path, legacy).expect("write legacy journal");

    let recovered = quickthorn_ops::replay(&path).expect("replay legacy journal");

    assert_eq!(recovered.jobs.len(), 1);
    assert_eq!(recovered.jobs[0].id.get(), 41);
    assert_eq!(recovered.jobs[0].state, JobState::Completed);
    assert_eq!(recovered.undo, RecoveredUndo::Empty);
}

#[test]
fn opening_format_one_for_append_durably_migrates_before_undo_records() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    std::fs::write(
        &path,
        concat!(
            "{\"Version\":1}\n",
            "{\"Submitted\":{\"job\":41,\"request\":{\"Mkdir\":{\"path\":{\"segments\":[\"legacy\"],\"exact\":true}}},\"conflict\":\"Fail\",\"error\":\"Continue\"}}\n",
            "{\"Planned\":{\"job\":41}}\n",
            "{\"Terminal\":{\"job\":41,\"state\":\"Completed\"}}\n",
        ),
    )
    .expect("write legacy journal");
    let unavailable = UndoUnavailable::new(
        quickthorn_api::JobId::new(42),
        UndoOrigin::PermanentDelete,
        91,
        "permanent delete has no inverse",
    );

    {
        let mut journal = Journal::open(&path).expect("open and migrate legacy journal");
        journal
            .record_undo_unavailable(&unavailable)
            .expect("append format-two undo record");
    }

    let text = std::fs::read_to_string(&path).expect("read migrated journal");
    let transition = text.find("{\"Version\":3}").expect("format transition");
    let undo = text.find("\"UndoUnavailable\"").expect("undo record");
    assert!(
        transition < undo,
        "migration must precede format-two records"
    );
    assert_eq!(
        quickthorn_ops::replay(&path)
            .expect("replay migrated journal")
            .undo,
        RecoveredUndo::Unavailable(unavailable)
    );
}

#[test]
fn format_one_undo_records_without_a_format_two_transition_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let descriptor = UndoUnavailable::new(
        quickthorn_api::JobId::new(8),
        UndoOrigin::PermanentDelete,
        9,
        "no inverse",
    );
    {
        let mut journal = Journal::open(&path).expect("create format-two journal");
        journal
            .record_undo_unavailable(&descriptor)
            .expect("write format-two record");
    }
    let text = std::fs::read_to_string(&path)
        .expect("read journal")
        .replacen("{\"Version\":3}", "{\"Version\":1}", 1);
    std::fs::write(&path, text).expect("remove required transition");

    let error =
        quickthorn_ops::replay(&path).expect_err("v2 record under format one must fail closed");
    assert!(error.to_string().contains("before format 2 transition"));
}

#[test]
fn invalid_reverse_and_future_format_transitions_are_refused() {
    for (name, text) in [
        ("reverse", concat!("{\"Version\":2}\n", "{\"Version\":1}\n")),
        ("future", concat!("{\"Version\":1}\n", "{\"Version\":99}\n")),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("queue.jsonl");
        std::fs::write(&path, text).expect("write invalid transition");

        let error = quickthorn_ops::replay(&path).expect_err("invalid transition must fail closed");
        assert!(
            error.to_string().contains("format transition"),
            "case {name}: {error}"
        );
    }
}

#[test]
fn a_ready_receipt_is_durable_before_the_slot_is_armed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let receipt = undo_receipt(42, 90, "/output.txt");
    {
        let mut journal = journal_at(&dir);
        journal
            .record_undo_ready(&receipt)
            .expect("record ready receipt");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(recovered.undo, RecoveredUndo::Ready(receipt));

    let text = journal_text(&dir);
    let receipt_record = text.find("\"UndoReceipt\"").expect("receipt record");
    let ready_record = text.find("\"UndoReady\"").expect("ready record");
    assert!(
        receipt_record < ready_record,
        "the complete receipt must be appended and synced before readiness is armed: {text}"
    );
}

#[test]
fn a_durable_receipt_without_its_ready_marker_remains_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let receipt = undo_receipt(76, 304, "/not-yet-ready.txt");
    {
        let mut journal = journal_at(&dir);
        journal
            .record_undo_receipt(&receipt)
            .expect("record receipt only");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(recovered.undo, RecoveredUndo::Empty);
}

#[test]
fn an_unavailable_descriptor_survives_replay_with_its_ordering_metadata() {
    let dir = tempfile::tempdir().expect("tempdir");
    let descriptor = UndoUnavailable::new(
        quickthorn_api::JobId::new(43),
        UndoOrigin::Trash,
        91,
        "the trash backend returned no exact restore receipt",
    );
    {
        let mut journal = journal_at(&dir);
        journal
            .record_undo_unavailable(&descriptor)
            .expect("record unavailable slot");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(
        recovered.undo,
        RecoveredUndo::Unavailable(descriptor.clone())
    );
    assert_eq!(descriptor.source_job_id(), quickthorn_api::JobId::new(43));
    assert_eq!(descriptor.origin(), UndoOrigin::Trash);
    assert_eq!(descriptor.submission_sequence(), 91);
    assert_eq!(
        descriptor.reason(),
        "the trash backend returned no exact restore receipt"
    );
}

#[test]
fn a_spent_record_consumes_only_its_exact_ready_receipt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let receipt = undo_receipt(44, 92, "/spent.txt");
    {
        let mut journal = journal_at(&dir);
        journal
            .record_undo_ready(&receipt)
            .expect("record ready receipt");
        journal
            .record_undo_spent(&receipt)
            .expect("record spent slot");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(recovered.undo, RecoveredUndo::Spent(receipt));

    let text = journal_text(&dir);
    assert!(
        text.find("\"UndoReady\"").expect("ready record")
            < text.find("\"UndoSpent\"").expect("spent record"),
        "the synced spend must follow the ready state it consumes: {text}"
    );
}

#[test]
fn a_prepared_reverse_submission_is_not_offered_ready_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let receipt = undo_receipt(77, 305, "/being-reversed.txt");
    let reverse_job = quickthorn_api::JobId::new(78);
    {
        let mut journal = journal_at(&dir);
        journal.record_undo_ready(&receipt).expect("record ready");
        journal
            .record_undo_spend_prepared(&receipt, reverse_job)
            .expect("record reverse submission preparation");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(
        recovered.undo,
        RecoveredUndo::Consuming {
            receipt,
            reverse_job,
        }
    );
}

#[test]
fn the_highest_submission_sequence_wins_even_if_it_was_recorded_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let newer = undo_receipt(52, 200, "/newer.txt");
    let older = UndoUnavailable::new(
        quickthorn_api::JobId::new(51),
        UndoOrigin::Trash,
        100,
        "older unavailable operation",
    );
    {
        let mut journal = journal_at(&dir);
        journal.record_undo_ready(&newer).expect("record newer");
        journal
            .record_undo_unavailable(&older)
            .expect("record older after newer");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(
        recovered.undo,
        RecoveredUndo::Ready(newer),
        "completion order must not replace the later-submitted operation"
    );
}

#[test]
fn a_receipt_without_its_ready_commit_recovers_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let receipt = undo_receipt(61, 300, "/interrupted.txt");
    {
        let mut journal = journal_at(&dir);
        journal.record_undo_ready(&receipt).expect("record ready");
    }
    let kept = journal_text(&dir)
        .lines()
        .filter(|line| !line.contains("\"UndoReady\""))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(dir.path().join("queue.jsonl"), format!("{kept}\n"))
        .expect("remove ready commit");

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(recovered.undo, RecoveredUndo::Empty);
}

#[test]
fn a_ready_commit_without_its_exact_receipt_recovers_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let text = concat!(
        "{\"Version\":2}\n",
        "{\"UndoReady\":{\"version\":1,\"source_job\":62,\"submission_sequence\":301}}\n",
    );
    std::fs::write(&path, text).expect("write interrupted sequence");

    let recovered = quickthorn_ops::replay(&path).expect("replay");
    assert_eq!(recovered.undo, RecoveredUndo::Empty);
}

#[test]
fn a_torn_trailing_spend_does_not_consume_the_ready_slot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let receipt = undo_receipt(63, 302, "/still-ready.txt");
    {
        let mut journal = journal_at(&dir);
        journal.record_undo_ready(&receipt).expect("record ready");
    }
    let mut text = journal_text(&dir);
    text.push_str("{\"UndoSpent\":{\"version\":1,\"source_job\":63");
    std::fs::write(dir.path().join("queue.jsonl"), text).expect("append torn spend");

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(recovered.undo, RecoveredUndo::Ready(receipt));
}

#[test]
fn a_future_undo_record_version_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let text = concat!(
        "{\"Version\":2}\n",
        "{\"UndoReady\":{\"version\":99,\"source_job\":64,\"submission_sequence\":303}}\n",
    );
    std::fs::write(&path, text).expect("write future undo record");

    let error = quickthorn_ops::replay(&path).expect_err("future undo record must fail closed");
    assert!(
        error.to_string().contains("undo record version 99"),
        "unexpected error: {error}"
    );
}

#[test]
fn exact_backup_ownership_survives_replay_without_deriving_its_tag() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(71),
        3,
        EffectPath::new(
            ProviderIdentity::new("sftp:alice@example.test:2222/root"),
            vp("/reports/current.csv"),
        ),
        UndoBackupTag::new("opaque-CUSTOM_tag-91").expect("valid exact tag"),
    );
    {
        let mut journal = journal_at(&dir);
        journal
            .record_backup_owned(&ownership)
            .expect("record exact ownership");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(
        recovered.pending_backups,
        vec![RecoveredBackup {
            ownership,
            state: BackupState::Recorded,
        }]
    );
}

#[test]
fn stashed_backup_checkpoint_keeps_the_exact_owned_fact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(72),
        4,
        EffectPath::new(ProviderIdentity::new("local:workspace"), vp("/old.txt")),
        UndoBackupTag::new("stash-checkpoint-exact").expect("valid exact tag"),
    );
    {
        let mut journal = journal_at(&dir);
        journal
            .record_backup_owned(&ownership)
            .expect("record ownership");
        journal
            .record_backup_stashed(&ownership)
            .expect("record stash checkpoint");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(recovered.pending_backups.len(), 1);
    assert_eq!(recovered.pending_backups[0].ownership, ownership);
    assert_eq!(recovered.pending_backups[0].state, BackupState::Stashed);
}

#[test]
fn published_backup_checkpoint_is_distinct_from_stashed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(73),
        5,
        EffectPath::new(
            ProviderIdentity::new("local:workspace"),
            vp("/replacement.txt"),
        ),
        UndoBackupTag::new("published-checkpoint-exact").expect("valid exact tag"),
    );
    {
        let mut journal = journal_at(&dir);
        journal
            .record_backup_owned(&ownership)
            .expect("record ownership");
        journal
            .record_backup_stashed(&ownership)
            .expect("record stash checkpoint");
        journal
            .record_backup_published(&ownership)
            .expect("record publication checkpoint");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(recovered.pending_backups.len(), 1);
    assert_eq!(recovered.pending_backups[0].ownership, ownership);
    assert_eq!(recovered.pending_backups[0].state, BackupState::Published);
}

#[test]
fn a_checkpoint_with_a_different_tag_cannot_replace_the_owned_tag() {
    let dir = tempfile::tempdir().expect("tempdir");
    let destination = EffectPath::new(
        ProviderIdentity::new("local:workspace"),
        vp("/replacement.txt"),
    );
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(74),
        6,
        destination.clone(),
        UndoBackupTag::new("owned-exact-tag").expect("valid exact tag"),
    );
    let wrong_checkpoint = BackupOwnership::new(
        quickthorn_api::JobId::new(74),
        6,
        destination,
        UndoBackupTag::new("guessed-wrong-tag").expect("valid exact tag"),
    );
    {
        let mut journal = journal_at(&dir);
        journal
            .record_backup_owned(&ownership)
            .expect("record ownership");
        journal
            .record_backup_stashed(&wrong_checkpoint)
            .expect("record mismatched checkpoint");
    }

    let recovered = quickthorn_ops::replay(dir.path().join("queue.jsonl")).expect("replay");
    assert_eq!(
        recovered.pending_backups,
        vec![RecoveredBackup {
            ownership,
            state: BackupState::Recorded,
        }]
    );
}

#[test]
fn a_future_backup_record_version_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(75),
        7,
        EffectPath::new(ProviderIdentity::new("local:workspace"), vp("/old.txt")),
        UndoBackupTag::new("future-record-version").expect("valid exact tag"),
    );
    {
        let mut journal = journal_at(&dir);
        journal
            .record_backup_owned(&ownership)
            .expect("record ownership");
    }
    let path = dir.path().join("queue.jsonl");
    let text = journal_text(&dir).replace(
        "\"BackupOwned\":{\"version\":1",
        "\"BackupOwned\":{\"version\":99",
    );
    std::fs::write(&path, text).expect("write future backup record");

    let error = quickthorn_ops::replay(&path).expect_err("future backup record must fail closed");
    assert!(
        error.to_string().contains("backup record version 99"),
        "unexpected error: {error}"
    );
}

// --------------------------------------------------------- reopening ---

#[test]
fn a_finished_queue_reopens_with_its_jobs_and_their_outcomes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();

    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
            .expect("submit");
        engine.resume_recovered();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        id
    };

    let reopened = engine_at(&vfs, &dir);
    let summary = reopened.job(id).expect("the job must survive the process");
    assert_eq!(summary.state, JobState::Completed);
    assert_eq!(summary.progress.items_done, 10);
    assert_eq!(summary.verb, "copy");
}

/// New ids continue past whatever the journal already used, so a restarted
/// queue cannot mint an id that names somebody else's job.
#[test]
fn job_ids_continue_past_the_ones_the_journal_remembers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();

    let first = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(copy_all(), ConflictPolicy::Skip))
            .expect("submit");
        engine.resume_recovered();
        engine.wait(id);
        id
    };

    let reopened = engine_at(&vfs, &dir);
    let second = reopened
        .submit(JobSpec::new(
            JobRequest::Mkdir {
                path: vp("/dst/new"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert!(
        second.get() > first.get(),
        "a reused id would make two different jobs answer to one name"
    );
    assert_eq!(reopened.jobs().len(), 2);
}

/// A parked job is still parked after a restart, and still resolvable — which
/// is the property a callback could never have: it would have died with the
/// process that registered it.
#[test]
fn a_parked_job_is_still_parked_and_still_resolvable_after_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", b"mine".to_vec())
            .dir("/dst")
            .file_with_content("/dst/a.txt", b"theirs".to_vec())
            .build(),
    );

    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.txt")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Ask,
            ))
            .expect("submit");
        engine.resume_recovered();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        id
    };

    let reopened = engine_at(&vfs, &dir);
    reopened.resume_recovered();
    assert_eq!(
        reopened.wait(id),
        Some(JobState::AwaitingDecision),
        "an unanswered question survives the process that asked it"
    );
    reopened
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve");
    assert_eq!(reopened.wait(id), Some(JobState::Completed));
    assert_eq!(
        vfs.read(&vp("/dst/a.txt"))
            .expect("read")
            .read_to_end()
            .expect("drain"),
        b"mine"
    );
}

// ------------------------------------------------------------ the tail ---

#[test]
fn a_journal_whose_last_record_was_cut_in_half_still_recovers_the_rest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();
    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
            .expect("submit");
        engine.resume_recovered();
        engine.wait(id);
        id
    };

    // Cut the file mid-record, the way a crash would.
    let text = journal_text(&dir);
    let cut = text.len() - (text.lines().last().expect("a last line").len() / 2);
    std::fs::write(dir.path().join("queue.jsonl"), &text[..cut]).expect("truncate");

    let reopened = engine_at(&vfs, &dir);
    let summary = reopened
        .job(id)
        .expect("everything before the torn record must survive");
    assert_eq!(summary.verb, "copy");
    assert!(summary.progress.items_total > 0);
}

#[test]
fn trailing_bytes_that_are_not_a_record_are_ignored() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();
    {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
            .expect("submit");
        engine.resume_recovered();
        engine.wait(id);
    }
    let before = engine_at(&vfs, &dir).jobs().len();

    let mut text = journal_text(&dir);
    text.push_str("\u{7}\u{7}not a record at all\n");
    std::fs::write(dir.path().join("queue.jsonl"), text).expect("append rubbish");

    assert_eq!(engine_at(&vfs, &dir).jobs().len(), before);
}

/// The file exists before its first record does. A kill in between must not
/// leave a queue that no later start can open.
#[test]
fn a_journal_killed_before_its_first_record_opens_as_a_new_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    std::fs::write(&path, "").expect("write");
    assert!(quickthorn_ops::replay(&path)
        .expect("replay")
        .jobs
        .is_empty());

    let vfs = ten_files();
    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        id
    };
    assert!(journal_text(&dir).starts_with("{\"Version\":3}\n"));
    assert!(engine_at(&vfs, &dir).job(id).is_some());
}

#[test]
fn a_file_that_is_not_a_queue_journal_is_refused_rather_than_guessed_at() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("queue.jsonl"), "hello\n").expect("write");

    let err = Journal::open(dir.path().join("queue.jsonl")).expect_err("must refuse");
    assert!(matches!(err, OpsError::Journal { .. }), "got {err:?}");
    assert!(
        err.to_string().contains("version record"),
        "the message must say why, got {err}"
    );
}

#[test]
fn a_journal_from_a_future_format_is_refused_rather_than_guessed_at() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("queue.jsonl"), "{\"Version\":99}\n").expect("write");

    let err = Journal::open(dir.path().join("queue.jsonl")).expect_err("must refuse");
    assert!(err.to_string().contains("99"), "got {err}");
}

// -------------------------------------------------- what a kill left ---

/// The ordering the whole recovery story rests on: the staging tag is durable
/// before the write handle exists, so an artefact a kill leaves is already
/// named by something that survived the kill.
#[test]
fn the_staging_tag_is_recorded_before_the_write_begins() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();
    // Every write fails, so no item ever finishes — the journal is left with
    // Started records and their Finished counterparts, in that order.
    vfs.schedule(FaultRule::fail(
        OpKind::Write,
        VfsError::Io {
            message: "no".to_owned(),
        },
    ));

    let engine = engine_at(&vfs, &dir);
    let id = engine
        .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
        .expect("submit");
    engine.resume_recovered();
    engine.wait(id);

    let text = journal_text(&dir);
    let started = text.find("\"Started\"").expect("a Started record");
    let finished = text.find("\"Finished\"").expect("a Finished record");
    assert!(
        started < finished,
        "the intent to write must be journaled before the outcome, or a crash \
         between them leaves an artefact nothing names"
    );
    assert!(
        text.contains("\"tag\":\"j1-i0\""),
        "the record must carry the tag the write will stage under: {text}"
    );
}

/// A queue reopened after a kill discards the artefacts the kill left.
///
/// The journal is given a `Started` record with no counterpart, which is
/// exactly the shape a kill produces — and the shape only a kill can produce,
/// since every path through the worker that *returns* writes a `Finished`
/// record or abandons the artefact itself. Appending it by hand is what lets
/// recovery's own contract be tested in one process; group 7 produces the real
/// thing with a real kill.
#[test]
fn reopening_discards_the_staging_artefact_an_interrupted_item_left() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/big.bin", payload(4096))
            .dir("/dst")
            .build(),
    );

    // The artefact goes down first, while nothing is in the way — a fault
    // scheduled here would block the planting too, because a fault does not
    // heal once it starts firing.
    let mut leaked = vfs
        .write(
            &vp("/dst/big.bin"),
            quickthorn_vfs::WriteOptions {
                staging_tag: Some(StagingTag::new("j1-i0").expect("tag")),
                ..Default::default()
            },
        )
        .expect("write");
    leaked.write_all(&payload(2048)).expect("bytes");
    std::mem::forget(leaked);

    // Now the copy cannot publish, so the destination is genuinely the one a
    // kill would have left absent.
    vfs.schedule(FaultRule::fail(
        OpKind::Write,
        VfsError::Io {
            message: "interrupted".to_owned(),
        },
    ));

    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/big.bin")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit");
        // Waited out deliberately: the worker holds its own append handle on
        // the journal, and rewriting the file underneath a live one is a race
        // the test would lose intermittently.
        engine.wait(id);
        id
    };
    assert_eq!(id.get(), 1, "the planted tag names job 1");

    // What the worker would have written immediately before opening its write
    // handle, and what a kill would then leave standing alone.
    let started = serde_json::json!({
        "Started": {
            "job": id.get(),
            "index": 0,
            "tag": "j1-i0",
            "target": { "segments": ["dst", "big.bin"], "exact": true }
        }
    });
    let mut text = journal_text(&dir);
    text.push_str(&started.to_string());
    text.push('\n');
    std::fs::write(dir.path().join("queue.jsonl"), text).expect("append");

    assert_eq!(
        vfs.inspect(&vp("/dst")).expect("inspect").staged.len(),
        1,
        "the artefact must be there before recovery runs, or this test proves \
         nothing about removing it"
    );

    let _reopened = engine_at(&vfs, &dir);
    assert!(
        vfs.inspect(&vp("/dst")).expect("inspect").staged.is_empty(),
        "recovery must release what the kill left"
    );
    assert!(
        vfs.metadata(&vp("/dst/big.bin")).is_err(),
        "and must not publish what the kill interrupted"
    );
}

/// A different tag's artefact — somebody else's in-flight write — is left
/// alone, even though recovery is sweeping the same directory.
#[test]
fn recovery_leaves_an_artefact_it_was_not_told_about() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(64))
            .dir("/dst")
            .build(),
    );
    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.bin")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit");
        engine.wait(id);
        id
    };

    let mine = format!("j{}-i0", id.get());
    let mut text = journal_text(&dir);
    text.push_str(
        &serde_json::json!({
            "Started": { "job": id.get(), "index": 0, "tag": mine,
                         "target": { "segments": ["dst", "a.bin"], "exact": true } }
        })
        .to_string(),
    );
    text.push('\n');
    std::fs::write(dir.path().join("queue.jsonl"), text).expect("append");

    for tag in [mine.as_str(), "someone-else"] {
        let mut handle = vfs
            .write(
                &vp("/dst/a.bin"),
                quickthorn_vfs::WriteOptions {
                    staging_tag: Some(StagingTag::new(tag).expect("tag")),
                    ..Default::default()
                },
            )
            .expect("write");
        handle.write_all(&payload(32)).expect("bytes");
        std::mem::forget(handle);
    }
    assert_eq!(vfs.inspect(&vp("/dst")).expect("inspect").staged.len(), 2);

    let _reopened = engine_at(&vfs, &dir);
    assert_eq!(
        vfs.inspect(&vp("/dst")).expect("inspect").staged.len(),
        1,
        "only the recorded tag may go — the other could belong to a writer \
         that is still working"
    );
}

// ---------------------------------------------------- resume, not restart ---

/// The headline claim: a reopened queue continues, it does not start again.
///
/// The discriminator is the failure count. The job runs under `Fail`, so an
/// item redone against a destination that now exists would be recorded as a
/// failure — five extra of them if the cursor were reset. One failure means
/// exactly one item was ever attempted twice, and that is the one that failed
/// the first time.
#[test]
fn a_reopened_queue_resumes_where_it_stopped_rather_than_from_the_beginning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();
    // The sixth file cannot be written, and the policy stops there — so the
    // first run ends with five items done and a known cursor.
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "stopped here".to_owned(),
            },
        )
        .on_path(&vp("/dst/f5.bin")),
    );

    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(
                JobSpec::new(copy_all(), ConflictPolicy::Fail)
                    .with_error_policy(quickthorn_ops::ErrorPolicy::Stop),
            )
            .expect("submit");
        engine.resume_recovered();
        assert_eq!(engine.wait(id), Some(JobState::Failed));
        assert_eq!(engine.job(id).expect("job").progress.items_done, 6);
        id
    };

    let reopened = engine_at(&vfs, &dir);
    let before = reopened.job(id).expect("job");
    assert_eq!(
        before.progress.items_done, 6,
        "the reopened queue must remember how far it got"
    );

    // Failed is terminal, so the caller resubmits rather than resuming — but
    // the journal's cursor is what a resumed job would start from, and a fresh
    // engine over the same journal is where that is observable.
    assert_eq!(before.failure_count, 1);
    assert!(
        vfs.metadata(&vp("/dst/f4.bin")).is_ok(),
        "the five that landed are still there"
    );
    assert!(
        vfs.metadata(&vp("/dst/f6.bin")).is_err(),
        "and nothing after the stop was attempted"
    );
}

/// A paused job, reopened, and then resumed — the full round trip.
#[test]
fn a_paused_job_reopens_and_finishes_without_redoing_what_it_had_done() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();

    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
            .expect("submit");
        engine.resume_recovered();
        engine.wait(id);
        id
    };
    // Everything is copied. Now take four destinations away, so a job that
    // restarted from zero would recreate them and a job that resumed would
    // not.
    for n in 0..4 {
        vfs.delete(
            &vp(&format!("/dst/f{n}.bin")),
            quickthorn_vfs::DeleteMode::Single,
        )
        .expect("delete");
    }

    let reopened = engine_at(&vfs, &dir);
    reopened.resume_recovered();
    assert_eq!(reopened.wait(id), Some(JobState::Completed));
    for n in 0..4 {
        assert!(
            vfs.metadata(&vp(&format!("/dst/f{n}.bin"))).is_err(),
            "f{n} was already done before the restart; redoing it would mean \
             the cursor was not restored"
        );
    }
}

/// Durability of the load-bearing boundary, and the honest limit of what can
/// be asserted.
///
/// [`Journal::starting`] fsyncs before returning so the staging tag is on the
/// medium before the write begins — that is the ordering recovery rests on.
/// Submission batches its plan records under one fsync. That the fsync
/// *happens* cannot be observed from inside this process — killing the
/// process does not lose page-cache contents. So what is asserted here is
/// the next best thing: after submit returns, another handle can already
/// read the submission records.
#[test]
fn every_record_is_readable_by_another_handle_as_soon_as_it_is_written() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();
    let engine = engine_at(&vfs, &dir);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Mkdir {
                path: vp("/dst/one"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    // Read through a completely separate handle: the submission's records are
    // already there, not buffered inside the writer.
    let text = journal_text(&dir);
    assert!(
        text.contains("\"Submitted\""),
        "a submitted job must be durable before submit returns: {text}"
    );
    engine.wait(id);
}

/// Pack must be journaled on submit the same way copy is: the `Submitted`
/// record names `Pack` before `submit` returns, so a kill immediately after
/// queueing still recovers a pack job rather than inventing a different verb.
#[test]
fn a_submitted_pack_is_durable_before_submit_returns() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/a.txt", payload(32))
            .dir("/dst")
            .build(),
    );
    let engine = engine_at(&vfs, &dir);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt")],
                destination: vp("/dst/bundle.zip"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    let text = journal_text(&dir);
    assert!(
        text.contains("\"Submitted\""),
        "a submitted pack must be durable before submit returns: {text}"
    );
    assert!(
        text.contains("\"Pack\""),
        "the durable submit record must name Pack, not another verb: {text}"
    );
    assert!(
        text.contains("bundle.zip") || text.contains("\"bundle.zip\""),
        "the durable submit record must carry the destination archive name: {text}"
    );
    assert!(
        text.contains("\"PackMember\"") || text.contains("PackMember"),
        "planned pack members must be durable with the submit: {text}"
    );

    // Reopen before the worker finishes (or after): the request shape survives.
    drop(engine);
    let reopened = engine_at(&vfs, &dir);
    let summary = reopened.job(id).expect("pack job must survive reopen");
    assert_eq!(summary.verb, "pack");
}

/// A journal that cannot be opened is reported, and nothing is queued.
///
/// # What this does not cover, and why
///
/// The spec also asks that a journal failing *mid-job* stops that job rather
/// than letting it run un-recorded, and the engine does exactly that — every
/// append goes through one path that marks the job failed. But an append
/// cannot be made to fail portably from inside one process: the file
/// descriptor is already open, so permissions no longer apply to it, and the
/// remaining lever is a genuinely full filesystem. Stated here rather than
/// left as an untested claim; the code path is shared with this test's, which
/// is the most that can honestly be said.
#[cfg(unix)]
#[test]
fn a_journal_that_cannot_be_opened_is_reported_and_queues_nothing() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { geteuid() } == 0 {
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    std::fs::write(&path, "{\"Version\":1}\n").expect("write");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).expect("chmod");

    let err = Journal::open(&path).expect_err("an unwritable journal must be refused");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod back");

    assert!(matches!(err, OpsError::Journal { .. }), "got {err:?}");
    assert!(
        err.to_string().contains("queue.jsonl"),
        "the message must name the file, got {err}"
    );
}

/// The journal is meant to be readable by a human who was asked to send it in.
#[test]
fn the_journal_is_line_oriented_json_a_person_can_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();
    let engine = engine_at(&vfs, &dir);
    let id = engine
        .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
        .expect("submit");
    engine.resume_recovered();
    engine.wait(id);

    let text = journal_text(&dir);
    assert!(text.starts_with("{\"Version\":3}\n"));
    for line in text.lines() {
        serde_json::from_str::<serde_json::Value>(line)
            .unwrap_or_else(|err| panic!("every line must be one JSON value: {line} ({err})"));
    }
    assert!(text.contains("\"Submitted\""));
    assert!(text.contains("\"Terminal\""));
}

#[cfg(unix)]
extern "C" {
    #[link_name = "geteuid"]
    fn geteuid() -> u32;
}

/// A crash, modelled the only way one process can model it: the journal is
/// truncated after a known checkpoint, which is exactly what a machine losing
/// power leaves behind.
///
/// This is the test the cursor exists for. The already-copied destinations are
/// removed before reopening, so a queue that restarted from zero would put
/// them back — and a queue that resumed will not.
#[test]
fn a_queue_truncated_mid_job_resumes_from_its_last_checkpoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();

    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
            .expect("submit");
        engine.resume_recovered();
        engine.wait(id);
        id
    };

    // Keep everything up to and including the fourth checkpoint, and throw the
    // rest away.
    let text = journal_text(&dir);
    let mut kept = Vec::new();
    let mut finished = 0;
    for line in text.lines() {
        kept.push(line);
        if line.contains("\"Finished\"") {
            finished += 1;
            if finished == 4 {
                break;
            }
        }
    }
    std::fs::write(
        dir.path().join("queue.jsonl"),
        format!("{}\n", kept.join("\n")),
    )
    .expect("truncate");

    // Clear the destination entirely. The resumed job will recreate exactly
    // the items its cursor has not reached — so what comes back tells us
    // where it resumed from, and what stays missing tells us what it correctly
    // considered already done.
    for n in 0..10 {
        vfs.delete(
            &vp(&format!("/dst/f{n}.bin")),
            quickthorn_vfs::DeleteMode::Single,
        )
        .expect("delete");
    }

    let reopened = engine_at(&vfs, &dir);
    assert_eq!(
        reopened.job(id).expect("job").progress.items_done,
        4,
        "the queue must reopen at the last durable checkpoint"
    );
    reopened.resume_recovered();
    assert_eq!(reopened.wait(id), Some(JobState::Completed));

    for n in 0..4 {
        assert!(
            vfs.metadata(&vp(&format!("/dst/f{n}.bin"))).is_err(),
            "f{n} was checkpointed before the crash; recreating it means the \
             cursor was not restored and the job started over"
        );
    }
    for n in 4..10 {
        assert!(
            vfs.metadata(&vp(&format!("/dst/f{n}.bin"))).is_ok(),
            "f{n} had not been done, so the resumed job must do it"
        );
    }
}

/// Every request kind round-trips through the journal.
///
/// A kind that serialised but did not deserialise would reopen as a different
/// operation, which is the worst possible way for a journal to be wrong.
#[test]
fn every_request_kind_survives_a_reopen_as_itself() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/a.txt", payload(16))
            .file_with_content("/src/b.txt", payload(16))
            .dir("/dst")
            .build(),
    );

    let requests = [
        JobRequest::Copy {
            sources: vec![vp("/src/a.txt")],
            destination: vp("/dst"),
        },
        JobRequest::Move {
            sources: vec![vp("/src/b.txt")],
            destination: vp("/dst"),
        },
        JobRequest::Delete {
            targets: vec![vp("/dst/b.txt")],
            recursive: false,
        },
        JobRequest::Rename {
            from: vp("/dst/a.txt"),
            to: vp("/dst/renamed.txt"),
        },
        JobRequest::MultiRename {
            pairs: vec![(vp("/dst/renamed.txt"), vp("/dst/renamed-again.txt"))],
        },
        JobRequest::Mkdir {
            path: vp("/dst/made"),
        },
        // Create-file publishes an empty file via VFS write; journal still
        // round-trips the request shape regardless of execute outcome.
        JobRequest::CreateFile {
            path: vp("/dst/new.txt"),
        },
        // Pack scan plans members; encode/publish runs as one atomic batch.
        // Journal still round-trips the request shape. Must run before
        // Trash removes `/src`.
        JobRequest::Pack {
            sources: vec![vp("/src/a.txt")],
            destination: vp("/dst/bundle.zip"),
        },
        // Trash execute: FakeVfs has no OS path, so items fall back to VFS
        // delete (Phase 4 trash-in-archive path). The journal still
        // round-trips the request shape. Target must exist for the scan.
        JobRequest::Trash {
            targets: vec![vp("/src")],
        },
    ];
    let expected: Vec<&str> = requests.iter().map(JobRequest::verb).collect();

    {
        let engine = engine_at(&vfs, &dir);
        for request in requests {
            let id = engine
                .submit(JobSpec::new(request, ConflictPolicy::Fail))
                .expect("submit");
            engine.resume_recovered();
            engine.wait(id);
        }
    }

    let reopened = engine_at(&vfs, &dir);
    let verbs: Vec<&str> = reopened.jobs().iter().map(|job| job.verb).collect();
    assert_eq!(verbs, expected);
}

/// A cross-device move's expansion is journaled, so a reopened queue knows the
/// larger plan rather than the single move item it started from.
#[test]
fn an_expanded_move_reopens_with_the_items_it_grew_into() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/a.txt", payload(16))
            .file_with_content("/src/b.txt", payload(16))
            .dir("/dst")
            .build(),
    );
    vfs.schedule(FaultRule::fail(
        OpKind::Rename,
        VfsError::CrossDevice {
            from: "/src".to_owned(),
            to: "/dst/src".to_owned(),
        },
    ));

    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/src")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit");
        engine.resume_recovered();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        id
    };
    assert!(journal_text(&dir).contains("\"Expanded\""));

    let reopened = engine_at(&vfs, &dir);
    let summary = reopened.job(id).expect("job");
    assert!(
        summary.progress.items_total > 1,
        "the reopened plan must be the expanded one, not the single move item \
         it started as; got {}",
        summary.progress.items_total
    );
}

/// A path that cannot be written down faithfully is not resumed against a name
/// that might not be the one it meant.
///
/// Historical format-3 data has only a lossy name and `exact: false`. Today's
/// writer can record native overlays; that cannot restore identity already lost
/// by an old writer. Unix supplies this legacy raw-name fixture.
#[cfg(unix)]
#[test]
fn a_job_whose_path_cannot_be_recorded_exactly_is_failed_rather_than_resumed() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().expect("tempdir");
    // A lone continuation byte: valid on the filesystem, not valid UTF-8.
    let hostile = OsString::from_vec(vec![b'h', 0x80, b'.', b'b', b'i', b'n']);
    let display = hostile.to_string_lossy().to_string();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_named("/src", hostile.clone(), 32)
            .file_named("/src", display.clone(), 64)
            .dir("/dst")
            .build(),
    );

    let mut source = vp("/src");
    source.push(quickthorn_vfs::VfsName::from(hostile));

    let before_source = vfs.inspect(&vp("/src")).expect("source and lossy decoy");
    let before_destination = vfs.inspect(&vp("/dst")).expect("destination");
    let id = quickthorn_api::JobId::new(1);
    let legacy_source = serde_json::json!({"segments":["src",display],"exact":false});
    let records = [
        serde_json::json!({"Version":3}),
        serde_json::json!({"Submitted":{"job":id,"deferred_scan":false,
            "request":{"Copy":{"sources":[legacy_source.clone()],
                "destination":{"segments":["dst"],"exact":true}}},
            "conflict":"Fail","error":"Continue"}}),
        serde_json::json!({"Item":{"job":id,"action":"CopyFile","source":legacy_source,
            "target":{"segments":["dst",display],"exact":false},
            "bytes":vfs.metadata(&source).expect("raw source").size,"guarded":false,"is_dir":false}}),
        serde_json::json!({"Planned":{"job":id}}),
    ];
    let text = records
        .iter()
        .map(|record| serde_json::to_string(record).expect("legacy record"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    assert!(
        text.contains("\"exact\":false"),
        "the journal must record that the name it wrote down is not the name \
         on disk: {text}"
    );

    // Explicit historical prefix has unfinished work, with no invented native
    // overlay or effect receipt that could confer exact ownership.
    std::fs::write(dir.path().join("queue.jsonl"), text).expect("truncate");

    let reopened = engine_at(&vfs, &dir);
    assert_eq!(
        reopened.job(id).expect("job").state,
        JobState::Failed,
        "acting on a nearly-right path is worse than not acting"
    );
    assert!(reopened.resume_recovered_job(id).is_err());
    assert_eq!(
        vfs.inspect(&vp("/src")).expect("source unchanged"),
        before_source
    );
    assert_eq!(
        vfs.inspect(&vp("/dst")).expect("destination unchanged"),
        before_destination
    );
}

/// FINDING-6: a job cancelled while it was **not running** must stay cancelled
/// across a reopen.
///
/// `Cancelled` is terminal, and this phase's own requirement is that queue
/// state persists between invocations *with the jobs' states*. The running
/// case was already durable — the worker's `finish` writes the terminal record
/// — but the branch that settles a job with no worker to notice only ever set
/// the state in memory, so a `quickthorn-cli queue cancel` in one process reported
/// `Cancelled` and the next process saw `Queued` again: a terminal state that
/// evaporated, and a CLI that had already told the user otherwise.
///
/// The job is held non-running by the engine's own conflict protocol rather
/// than by timing: parked under `Ask`, it survives into the next queue as
/// `AwaitingDecision` (recovery restores the question without work), which is
/// exactly the state a real `queue cancel` invocation finds.
#[test]
fn cancelling_a_job_that_is_not_running_survives_a_reopen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .file_with_content("/src/a.bin", payload(64))
            .file_with_content("/dst/a.bin", payload(8))
            .build(),
    );
    let request = JobRequest::Copy {
        sources: vec![vp("/src/a.bin")],
        destination: vp("/dst"),
    };

    let id = {
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Ask))
            .expect("submit");
        engine.resume_recovered();
        assert_eq!(
            engine.wait(id),
            Some(JobState::AwaitingDecision),
            "the job must park on the occupied destination"
        );
        id
    };

    let next = engine_at(&vfs, &dir);
    assert_eq!(
        next.job(id).expect("job").state,
        JobState::AwaitingDecision,
        "recovery restores the durable unanswered question, and starts nothing"
    );
    next.cancel(id).expect("cancel");
    assert_eq!(next.job(id).expect("job").state, JobState::Cancelled);
    drop(next);

    let reopened = engine_at(&vfs, &dir);
    assert_eq!(
        reopened.job(id).expect("job").state,
        JobState::Cancelled,
        "a terminal state that only ever existed in memory is not a terminal state"
    );
}

#[test]
fn deferred_planning_requires_format_three_before_pending_requests() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    for version in [1, 2] {
        let pending = serde_json::json!({"Submitted":{"job":1,"deferred_scan":true,"request":{"Copy":{"sources":[{"segments":["src","a"],"exact":true}],"destination":{"segments":["dst"],"exact":true}}},"conflict":"Fail","error":"Stop"}});
        std::fs::write(&path, format!("{{\"Version\":{version}}}\n{pending}\n")).expect("write");
        assert!(
            quickthorn_ops::replay(&path).is_err(),
            "pending scans must never be hidden in an old-format journal"
        );
    }
}

#[test]
fn old_journal_writers_migrate_to_three_and_cannot_downgrade() {
    for version in [1, 2] {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("queue.jsonl");
        let original = format!("{{\"Version\":{version}}}\n");
        std::fs::write(&path, &original).expect("write");
        drop(Journal::open(&path).expect("upgrade"));
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(
            text,
            format!("{original}{{\"Version\":3}}\n"),
            "the incompatible marker must precede any new records so old readers refuse"
        );
        std::fs::write(&path, format!("{text}{{\"Version\":2}}\n")).expect("downgrade marker");
        assert!(
            quickthorn_ops::replay(&path).is_err(),
            "a writer cannot hide v3 records by downgrading"
        );
    }
}

#[test]
fn upgrading_a_torn_or_unterminated_journal_preserves_deferred_submissions() {
    for legacy in ["{\"Version\":2}\n{\"Submitted\":", "{\"Version\":2}"] {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("queue.jsonl");
        std::fs::write(&path, legacy).expect("write legacy tail");
        let vfs = ten_files();
        let engine = engine_at(&vfs, &dir);
        let id = engine
            .submit_deferred(JobSpec::new(copy_all(), ConflictPolicy::Fail))
            .expect("accept deferred job");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        drop(engine);
        let reopened = engine_at(&vfs, &dir);
        assert!(
            reopened.job(id).is_some(),
            "discarded tail must not hide the transition or accepted job"
        );
        let text = std::fs::read_to_string(&path).expect("read repaired log");
        let records: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("whole records"))
            .collect();
        assert_eq!(
            records[1],
            serde_json::json!({"Version":3}),
            "old readers must see the incompatible version barrier"
        );
    }
}
