//! Task 9.3 (`workspace-operations-redesign`): `FileOutcomeRow` carries real
//! per-row transferred/total bytes instead of no byte fields at all.
//!
//! Every settled row's bytes come from what the engine actually measured at
//! its own checkpoint — never copied from a different row's live
//! `current_item` progress. A row whose transferred amount was genuinely
//! never measured (a failed read has no partial-bytes signal) reports
//! [`WorkTotal::Unknown`], not a fabricated zero.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, FileOutcomeResult, FileOutcomeRow, JobRequest,
    JobSpec, JobState, WorkTotal,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider, WriteOptions};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 37 + 11) % 251) as u8).collect()
}

fn engine(vfs: &Arc<FakeVfs>) -> Engine {
    Engine::new(Arc::clone(vfs) as Arc<_>, |_| {})
}

/// One job mixing a real success, a skip, a read failure and a still-pending
/// file, snapshotted twice: once mid-run (the pending file's read is held
/// open) and once after everything settles. Every expected byte count is
/// read from the fixture's own payloads, never typed as a bare number.
#[test]
fn settled_and_pending_rows_carry_the_items_own_measured_bytes_never_a_borrowed_or_fabricated_one()
{
    let ok_bytes = payload(23);
    let skip_bytes = payload(41);
    let fail_bytes = payload(59);
    let pending_bytes = payload(77);

    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/ok.bin", ok_bytes.clone())
            .file_with_content("/src/skip.bin", skip_bytes.clone())
            .file_with_content("/src/fail.bin", fail_bytes.clone())
            .file_with_content("/src/pending.bin", pending_bytes.clone())
            .dir("/dst")
            .file_with_content("/dst/skip.bin", payload(999))
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Io {
                message: "disk error".to_owned(),
            },
        )
        .on_path(&vp("/src/fail.bin")),
    );
    let (hang, gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(hang.on_path(&vp("/src/pending.bin")));

    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![
                    vp("/src/ok.bin"),
                    vp("/src/skip.bin"),
                    vp("/src/fail.bin"),
                    vp("/src/pending.bin"),
                ],
                destination: vp("/dst"),
            },
            ConflictPolicy::Skip,
        ))
        .expect("submit copy");

    assert!(
        gate.wait_until_entered(Duration::from_secs(10)),
        "must hang while pending.bin's read is in flight"
    );

    let mid = engine.file_outcomes(id, 0, 4).expect("mid-run window");
    assert_eq!(mid.rows.len(), 4);

    match &mid.rows[0] {
        FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => {
            assert!(path.ends_with("ok.bin"));
            assert_eq!(*result, FileOutcomeResult::Succeeded);
            assert_eq!(
                *transferred,
                WorkTotal::Known(ok_bytes.len() as u64),
                "a succeeded row's transferred bytes are what was actually copied"
            );
            assert_eq!(*total, WorkTotal::Known(ok_bytes.len() as u64));
        }
        other => panic!("row 0 must be Settled/Succeeded: {other:?}"),
    }

    match &mid.rows[1] {
        FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => {
            assert!(path.ends_with("skip.bin"));
            assert_eq!(*result, FileOutcomeResult::Skipped);
            assert_eq!(
                *transferred,
                WorkTotal::Known(0),
                "a skipped row never streamed any bytes — a real zero, not a guess"
            );
            assert_eq!(
                *total,
                WorkTotal::Known(skip_bytes.len() as u64),
                "the plan still knows the skipped item's own size"
            );
        }
        other => panic!("row 1 must be Settled/Skipped: {other:?}"),
    }

    match &mid.rows[2] {
        FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => {
            assert!(path.ends_with("fail.bin"));
            assert_eq!(*result, FileOutcomeResult::Failed);
            assert_eq!(
                *transferred,
                WorkTotal::Unknown,
                "a failed read never measured any partial transferred amount — \
                 Unknown, not a fabricated zero or the planned total"
            );
            assert_eq!(*total, WorkTotal::Known(fail_bytes.len() as u64));
        }
        other => panic!("row 2 must be Settled/Failed: {other:?}"),
    }

    match &mid.rows[3] {
        FileOutcomeRow::Pending { path, total } => {
            assert!(path.ends_with("pending.bin"));
            assert_eq!(
                *total,
                WorkTotal::Known(pending_bytes.len() as u64),
                "a pending row's total comes from the plan, never a copied-in current_item value"
            );
        }
        other => panic!("row 3 (still in flight) must be Pending: {other:?}"),
    }

    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let after = engine.file_outcomes(id, 0, 4).expect("post-run window");
    match &after.rows[3] {
        FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => {
            assert!(path.ends_with("pending.bin"));
            assert_eq!(*result, FileOutcomeResult::Succeeded);
            assert_eq!(*transferred, WorkTotal::Known(pending_bytes.len() as u64));
            assert_eq!(*total, WorkTotal::Known(pending_bytes.len() as u64));
        }
        other => panic!("row 3 must settle Succeeded once released: {other:?}"),
    }
}

/// A same-filesystem rename moves one directory entry and streams nothing.
/// Its `Executed::Done` still reports `item.bytes()` — the pre-scan estimate,
/// handed straight back — so the settled row must report its transferred
/// amount as unavailable rather than repeating that estimate under a column
/// labelled "Transferred". The row must also agree with
/// `Observation::current_item`, which already reports `WorkTotal::Unknown`
/// for the same in-flight rename (`observation.rs`'s
/// `a_same_filesystem_rename_reports_unavailable_transfer_bytes_while_running`):
/// one item's transferred bytes cannot be unknown in one field and known in
/// the one beside it.
#[test]
fn a_renames_settled_row_reports_no_transferred_bytes_only_its_planned_size() {
    let content = payload(3571);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/old.txt", content.clone())
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Rename {
                from: vp("/old.txt"),
                to: vp("/new.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit rename");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let window = engine.file_outcomes(id, 0, 4).expect("rename window");
    match &window.rows[0] {
        FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => {
            assert!(path.ends_with("new.txt"));
            assert_eq!(*result, FileOutcomeResult::Succeeded);
            assert_eq!(
                *transferred,
                WorkTotal::Unknown,
                "a rename moved a directory entry, not bytes — reporting the \
                 planned size as transferred would be a fabricated measurement"
            );
            assert_eq!(
                *total,
                WorkTotal::Known(content.len() as u64),
                "the item's own size is still a known plan-time fact"
            );
        }
        other => panic!("the renamed file must settle Succeeded: {other:?}"),
    }
}

/// A permanent delete has no byte stream either, and its `Executed::Done`
/// reports the same pre-scan estimate a rename's does. Same rule: the size is
/// known, the transferred amount is not.
#[test]
fn a_deletes_settled_row_reports_no_transferred_bytes_only_its_planned_size() {
    let content = payload(1289);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/gone.bin", content.clone())
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/gone.bin")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit delete");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let window = engine.file_outcomes(id, 0, 4).expect("delete window");
    match &window.rows[0] {
        FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => {
            assert!(path.ends_with("gone.bin"));
            assert_eq!(*result, FileOutcomeResult::Succeeded);
            assert_eq!(
                *transferred,
                WorkTotal::Unknown,
                "nothing was read or written — no transferred amount exists to report"
            );
            assert_eq!(*total, WorkTotal::Known(content.len() as u64));
        }
        other => panic!("the deleted file must settle Succeeded: {other:?}"),
    }
}

/// The genuinely-unknown size the original brief asked for. `PlanItem::trash`
/// carries `bytes: 0` as a sentinel ("trash has no byte progress") and
/// `plan::scan_trash` reads the target's metadata and throws the size away —
/// so the plan does not know a trash item's size at all. Both the pending row
/// (held mid-run) and the settled row must say so, because `Known(0)` here
/// would report a real file with real content as 0 B.
#[test]
fn a_trash_rows_size_is_unknown_never_a_fabricated_zero() {
    let first = payload(613);
    let second = payload(907);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/first.bin", first.clone())
            .file_with_content("/second.bin", second.clone())
            .build(),
    );
    // `FakeVfs` has no OS path, so `execute_trash` falls back to
    // `VfsProvider::delete` — the same hook `observation.rs`'s trash test
    // uses to hold a trash item mid-flight.
    let (hang, gate) = FaultRule::hang(OpKind::Delete);
    vfs.schedule(hang.on_path(&vp("/first.bin")));

    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Trash {
                targets: vec![vp("/first.bin"), vp("/second.bin")],
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit trash");

    assert!(
        gate.wait_until_entered(Duration::from_secs(10)),
        "the first trash item must hang in the delete fallback"
    );

    // Snapshot first, release second, assert third: an assertion that fires
    // while the gate is still held would leave the engine's worker parked in
    // the fault forever, and `Engine`'s drop would then never return.
    let mid = engine
        .file_outcomes(id, 0, 4)
        .expect("mid-run trash window");
    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine
        .file_outcomes(id, 0, 4)
        .expect("post-run trash window");

    assert!(
        !first.is_empty() && !second.is_empty(),
        "the fixture's files really do have content, so 0 B would be wrong"
    );
    assert_eq!(mid.rows.len(), 2);
    for row in &mid.rows {
        match row {
            FileOutcomeRow::Pending { total, .. } => assert_eq!(
                *total,
                WorkTotal::Unknown,
                "the plan never learned a trash item's size — 0 B would be a \
                 fabricated fact about a real file"
            ),
            other => panic!("both trash items are still pending here: {other:?}"),
        }
    }

    assert_eq!(after.rows.len(), 2);
    for row in &after.rows {
        match row {
            FileOutcomeRow::Settled {
                result,
                transferred,
                total,
                ..
            } => {
                assert_eq!(*result, FileOutcomeResult::Succeeded);
                assert_eq!(
                    *transferred,
                    WorkTotal::Unknown,
                    "trash streams no bytes — nothing was transferred to measure"
                );
                assert_eq!(
                    *total,
                    WorkTotal::Unknown,
                    "a size nobody knows stays unknown once the row settles too"
                );
            }
            other => panic!("both trash items must settle Succeeded: {other:?}"),
        }
    }
}

/// A pack batch's sink reports one running total across every member sharing
/// the archive (`quickthorn_vfs::archive::pack`), and `Executed::Done` carries that
/// aggregate — never a per-member split. So no member row has a measured
/// transferred amount of its own; substituting the member's plan size would
/// print an estimate in the `Transferred` column and make it always equal the
/// `total` beside it. The measured aggregate stays where it is honest: the
/// job's own byte total.
#[test]
fn multi_member_pack_rows_report_no_per_member_transferred_split() {
    let a = payload(101);
    let b = payload(211);
    let c = payload(307);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/a.bin", a.clone())
            .file_with_content("/src/b.bin", b.clone())
            .file_with_content("/src/c.bin", c.clone())
            .dir("/dst")
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.bin"), vp("/src/b.bin"), vp("/src/c.bin")],
                destination: vp("/dst/backup.zip"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit pack");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let window = engine.file_outcomes(id, 0, 8).expect("pack window");
    let member_sizes = [a.len() as u64, b.len() as u64, c.len() as u64];
    assert_eq!(window.rows.len(), member_sizes.len());
    for (row, size) in window.rows.iter().zip(member_sizes) {
        match row {
            FileOutcomeRow::Settled {
                result,
                transferred,
                total,
                ..
            } => {
                assert_eq!(*result, FileOutcomeResult::Succeeded);
                assert_eq!(
                    *transferred,
                    WorkTotal::Unknown,
                    "the pack sink never split its one aggregate back out per \
                     member, so no member row has a measured amount to report"
                );
                assert_eq!(*total, WorkTotal::Known(size));
            }
            other => panic!("every pack member must settle Succeeded: {other:?}"),
        }
    }

    let job = engine.job(id).expect("job");
    assert_eq!(
        job.progress.bytes_done,
        member_sizes.iter().sum::<u64>(),
        "the measured aggregate is still reported where it is honest — the \
         job's own byte total, which the sink really does account for"
    );
}

/// The `Succeeded` copy row's transferred amount is the *measured* one, not
/// the plan's estimate. Proved by growing a source after the scan has already
/// sized it: the job is parked on a real collision (`ConflictPolicy::Ask`),
/// so nothing is in flight while the fixture changes, and the copy that then
/// runs reads more bytes than the plan predicted. `transferred` must follow
/// what was read; `total` stays the plan-time size every other reader of the
/// plan trusts.
#[test]
fn a_copied_rows_transferred_bytes_are_measured_not_the_plans_estimate() {
    let planned = payload(64);
    let grown = payload(64 * 3);
    assert_ne!(planned.len(), grown.len());
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/grow.bin", planned.clone())
            .dir("/dst")
            .file_with_content("/dst/grow.bin", payload(5))
            .build(),
    );

    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/grow.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit copy");
    assert_eq!(
        engine.wait(id),
        Some(JobState::AwaitingDecision),
        "the destination collision must park the job before the copy reads anything"
    );

    // Scanned at the old size; read at the new one.
    let mut handle = vfs
        .write(&vp("/src/grow.bin"), WriteOptions::default())
        .expect("open the source for a post-scan rewrite");
    handle.write_all(&grown).expect("grow the source");
    handle.finish().expect("publish the grown source");

    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve the collision");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let window = engine.file_outcomes(id, 0, 4).expect("copy window");
    match &window.rows[0] {
        FileOutcomeRow::Settled {
            path,
            transferred,
            total,
            ..
        } => {
            assert!(path.ends_with("grow.bin"));
            assert_eq!(
                *transferred,
                WorkTotal::Known(grown.len() as u64),
                "transferred is what the copy actually moved, not what the scan predicted"
            );
            assert_eq!(
                *total,
                WorkTotal::Known(planned.len() as u64),
                "total stays the plan-time size every other reader of the plan trusts"
            );
        }
        other => panic!("the grown file must settle Succeeded: {other:?}"),
    }
}
