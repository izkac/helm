//! Real journal-write failure at the existing overwrite checkpoint boundary.
use super::*;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("path")
}

#[test]
fn failure_parking_never_turns_a_stash_journal_failure_into_an_item_question() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"new-source".to_vec())
            .dir("/out")
            .file_with_content("/out/a", b"old-occupant-distinct".to_vec())
            .build(),
    );
    let (rule, gate) = FaultRule::hang(OpKind::StashUndoBackup);
    vfs.schedule(rule.on_path(&vp("/out/a")));
    let engine = Engine::open(
        vfs.clone(),
        crate::Journal::open(&path).expect("journal"),
        |_| {},
    )
    .expect("engine")
    .with_provider_identity(crate::ProviderIdentity::new("fake:failure-parking"));
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Overwrite,
            )
            .with_error_policy(quickthorn_api::ErrorPolicy::Ask),
        )
        .expect("submit");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    lock(&engine.shared.journal)
        .as_mut()
        .expect("journal")
        .make_read_only_for_test();
    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Failed));
    let summary = engine.job(id).expect("summary");
    assert!(summary.parked_failure.is_none());
    assert_eq!(summary.pending_failure_count, 0);
    assert_eq!(summary.progress.items_done, 0);
    assert!(matches!(
        engine.undo_status(),
        EngineUndoStatus::Unavailable(_)
    ));
    assert_eq!(
        vfs.read(&vp("/a"))
            .expect("source")
            .read_to_end()
            .expect("bytes"),
        b"new-source"
    );
    assert!(vfs.metadata(&vp("/out/a")).is_err());
    let backups = lock(&engine.shared.known_backups);
    assert_eq!(backups.len(), 1);
    let ownership = &backups.values().next().expect("recorded backup").ownership;
    assert_eq!(ownership.source_job_id(), id);
    assert_eq!(ownership.item_index(), 0);
    assert_eq!(ownership.destination().path(), &vp("/out/a"));
    vfs.restore_undo_backup(&vp("/out/a"), ownership.tag())
        .expect("exact old backup survived");
    assert_eq!(
        vfs.read(&vp("/out/a"))
            .expect("old entry")
            .read_to_end()
            .expect("old bytes"),
        b"old-occupant-distinct"
    );
}

#[test]
fn failure_parking_expansion_shifts_item_identity_and_group_end_but_keeps_scan_ordinal() {
    let make = |identity| PendingFailure {
        evidence: None,
        decisions: None,
        retry_proof: RetryProof::Unknown,
        attempt_announced_bytes: 0,
        retry_requested: false,
        identity,
        source: Some("/source".into()),
        target: "/target".into(),
        reason: "failure".into(),
        verify_error: None,
        trash_failure: None,
        scan_coverage: Vec::new(),
        scan_coverage_total: 0,
        effects: Vec::new(),
        unavailable_reasons: Vec::new(),
    };
    let mut pending = BTreeMap::new();
    for identity in [
        FailureIdentity::Scan { ordinal: 7 },
        FailureIdentity::Item { index: 4, end: 6 },
    ] {
        pending.insert(identity.clone(), make(identity));
    }
    shift_pending_failures(&mut pending, 1, 3);
    assert_eq!(
        pending
            .values()
            .map(|p| p.identity.clone())
            .collect::<Vec<_>>(),
        vec![
            FailureIdentity::Scan { ordinal: 7 },
            FailureIdentity::Item { index: 6, end: 8 }
        ]
    );
}

#[test]
fn failure_parking_bounds_each_display_reason_and_keeps_raw_paths_and_evidence() {
    let raw_reason = format!("{}:raw-tail", "???".repeat(2000));
    let raw_path = format!("/{}", "?".repeat(1200));
    let failure = PendingFailure {
        evidence: None,
        decisions: None,
        retry_proof: RetryProof::Unknown,
        attempt_announced_bytes: 0,
        retry_requested: false,
        identity: FailureIdentity::Item { index: 0, end: 1 },
        source: Some(raw_path.clone()),
        target: raw_path.clone(),
        reason: raw_reason.clone(),
        verify_error: None,
        trash_failure: None,
        scan_coverage: vec![(raw_path.clone(), raw_reason.clone())],
        scan_coverage_total: 1,
        effects: Vec::new(),
        unavailable_reasons: vec![raw_reason.clone()],
    };
    let bounded = failure.bounded();
    for reason in [
        &bounded.reason,
        &bounded.scan_coverage[0].1,
        &bounded.unavailable_reasons[0],
    ] {
        assert!(reason.chars().count() <= 1024);
        assert!(raw_reason.starts_with(reason.as_str()));
    }
    assert_eq!(bounded.source, failure.source);
    assert_eq!(bounded.target, raw_path);
    assert_eq!(bounded.scan_coverage[0].0, raw_path);
    assert_eq!(failure.reason, raw_reason);
    assert_eq!(failure.scan_coverage[0].1, raw_reason);
    assert_eq!(failure.unavailable_reasons[0], raw_reason);
}
