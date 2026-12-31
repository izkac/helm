//! KF35: an answered job's terminal state precedes its durable undo slot.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use quickthorn_ops::{
    Engine, ErrorPolicy, JobRequest, JobSpec, Journal, ProviderIdentity, RecoveredUndo,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use std::sync::mpsc;

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

fn workspace(vfs: &Arc<FakeVfs>) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new(mounts, path("/src"), path("/out")).unwrap()
}

fn queue_session(ws: Workspace) -> QueueSession {
    QueueSession {
        ws: Box::new(ws),
        ctx: DispatchContext::new().unwrap(),
        abort_after_bytes: None,
        _ephemeral: None,
        terminal_wait_observer: None,
    }
}

fn regression(named: bool, unrelated_question: bool) {
    let payload = b"answered transfer payload";
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file_with_content("/src/a", payload)
            .file_with_content("/out/occupied", b"retained occupant")
            .build(),
    );
    let tmp = tempfile::tempdir().unwrap();
    let journal_path = tmp.path().join("queue.jsonl");
    let mut ws = workspace(&vfs);
    let identity = ProviderIdentity::new("fake:cli-answer-finalization");
    let engine = Arc::new(
        Engine::open_with_provider_identity(
            vfs.clone(),
            identity.clone(),
            Journal::open(&journal_path).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    let mut session = queue_session(ws);

    // A real older slot makes accidental retention distinguishable from the
    // answered copy's receipt, both before arming and after reopen.
    let previous = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/out/previous"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(previous), Some(JobState::Completed));
    assert_eq!(session.undo_status().unwrap().source_job_id, Some(previous));

    let target = if named {
        "/out/occupied"
    } else {
        "/out/retried"
    };
    let read_gate = (!named).then(|| {
        let (rule, gate) = FaultRule::hang(OpKind::Read);
        vfs.schedule(rule.on_path(&path("/src/a")));
        gate
    });
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::CopyTo {
                    source: path("/src/a"),
                    target: path(target),
                },
                ConflictPolicy::Ask,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    if let Some(gate) = read_gate {
        assert!(gate.wait_until_entered(Duration::from_secs(20)));
        vfs.delete(&path("/src/a"), quickthorn_vfs::DeleteMode::Single)
            .unwrap();
        gate.release();
    }
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let question = session.job(id).unwrap();
    assert_eq!(question.parked_on.is_some(), named);
    assert_eq!(question.parked_failure.is_some(), !named);
    if !named {
        let failure = question.parked_failure.as_ref().unwrap();
        assert_eq!(failure.origin, quickthorn_api::FailureOrigin::Item);
        assert!(
            matches!(&question.decisions, Some(quickthorn_api::ParkedDecisions::Failure(decisions))
            if decisions.retry == quickthorn_api::DecisionAvailability::Available)
        );
        let mut source = vfs
            .write(&path("/src/a"), quickthorn_vfs::WriteOptions::default())
            .unwrap();
        source.write_all(payload).unwrap();
        source.finish().unwrap();
    }
    let unrelated = unrelated_question.then(|| {
        let other = engine
            .submit(JobSpec::new(
                JobRequest::CopyTo {
                    source: path("/src/a"),
                    target: path("/out/occupied"),
                },
                ConflictPolicy::Ask,
            ))
            .unwrap();
        assert_eq!(engine.wait(other), Some(JobState::AwaitingDecision));
        other
    });
    let (reached, release) = engine.hold_terminal_finalization();
    let (ordering_tx, ordering_rx) = mpsc::channel();
    let waiting_tx = ordering_tx.clone();
    session.terminal_wait_observer = Some(Box::new(move || {
        waiting_tx.send(false).unwrap();
    }));
    let worker = std::thread::spawn(move || {
        let result = if named {
            session.resolve_named(id, "chosen".into(), Some(question.generation))
        } else {
            session.resolve_failure(
                id,
                quickthorn_api::FailureDecision::Retry,
                Some(question.generation),
            )
        };
        assert!(result.is_ok(), "answer rejected: {result:?}");
        ordering_tx.send(true).unwrap();
        (session, result)
    });

    assert_eq!(
        reached
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|error| {
                panic!(
                    "terminal gate: {error:?}; actual job: {:?}; returned: {:?}",
                    engine.job(id),
                    ordering_rx.try_recv()
                )
            }),
        id
    );
    // Actual job/undo observations at the worker boundary, not fabricated facts.
    assert_eq!(engine.job(id).unwrap().state, JobState::Completed);
    assert!(matches!(
        engine.undo_status(),
        quickthorn_ops::EngineUndoStatus::Busy
    ));
    let landed = if named { "/out/chosen" } else { target };
    assert_eq!(
        vfs.read(&path(landed)).unwrap().read_to_end().unwrap(),
        payload
    );
    assert_eq!(
        vfs.read(&path("/src/a")).unwrap().read_to_end().unwrap(),
        payload
    );
    let RecoveredUndo::Ready(old) = quickthorn_ops::replay(&journal_path).unwrap().undo else {
        panic!("the previous durable receipt must still exist before arming")
    };
    assert_eq!(old.source_job_id(), previous);
    // The same channel witnesses either the real fence's waiting branch or
    // the real handler's return. The old false argument deterministically
    // returns first; no timeout/sleep is used as evidence of pending work.
    assert!(
        !ordering_rx.recv_timeout(Duration::from_secs(20)).unwrap(),
        "KF35: answer returned while terminal undo finalization was held"
    );
    release.send(()).unwrap();
    // A global Busy slot must not hide the addressed job's final event.
    while !ordering_rx.recv_timeout(Duration::from_secs(20)).unwrap() {}
    let (mut completed, result) = worker.join().unwrap();
    assert!(result.unwrap().contains("Completed"));
    if let Some(other) = unrelated {
        assert_eq!(completed.undo_status().unwrap().state, UndoState::Busy);
        assert_eq!(
            completed.job(other).unwrap().state,
            JobState::AwaitingDecision
        );
        engine.cancel(other).unwrap();
    }
    let undo = completed.undo_status().unwrap();
    assert_eq!(undo.state, UndoState::Ready);
    assert_eq!(undo.source_job_id, Some(id));
    assert_eq!(undo.operation_label.as_deref(), Some("copy"));
    drop(completed);
    drop(engine);

    let mut ws = workspace(&vfs);
    let reopened = Arc::new(
        Engine::open_with_provider_identity(
            vfs.clone(),
            identity.clone(),
            Journal::open(&journal_path).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap(),
    );
    ws.attach_engine(reopened.clone());
    let mut reopened_session = queue_session(ws);
    assert_eq!(reopened_session.job(id).unwrap().state, JobState::Completed);
    assert_eq!(
        reopened_session.job(id).unwrap().progress.bytes_done,
        payload.len() as u64
    );
    assert_eq!(reopened_session.undo_status().unwrap(), undo);
    let RecoveredUndo::Ready(receipt) = quickthorn_ops::replay(&journal_path).unwrap().undo else {
        panic!("the answered copy must have its durable receipt")
    };
    assert_eq!(receipt.source_job_id(), id);
    assert_eq!(receipt.origin(), quickthorn_ops::UndoOrigin::Copy);
    assert_eq!(receipt.effects().len(), 1);
    assert!(
        matches!(&receipt.effects()[0], quickthorn_ops::UndoEffect::Created { target, .. }
        if target.path() == &path(landed) && target.provider() == &identity)
    );
    let undo_job = reopened.submit_undo().unwrap();
    assert_eq!(reopened.wait(undo_job), Some(JobState::Completed));
    assert!(vfs.metadata(&path(landed)).is_err());
    assert!(vfs.metadata(&path("/out/previous")).is_ok());
    assert_eq!(
        vfs.read(&path("/out/occupied"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"retained occupant"
    );
    assert_eq!(
        vfs.read(&path("/src/a")).unwrap().read_to_end().unwrap(),
        payload
    );
}

#[test]
fn named_answer_waits_for_durable_terminal_finalization() {
    regression(true, false);
}

#[test]
fn failure_retry_waits_for_durable_terminal_finalization() {
    regression(false, false);
}

#[test]
fn named_answer_uses_own_final_event_while_unrelated_question_is_busy() {
    regression(true, true);
}

/// `link --wait` ended while its undo step was still being saved, so the next
/// `undo` found nothing to undo.
#[test]
fn a_waited_submission_returns_only_after_its_undo_step_is_saved() {
    let vfs = Arc::new(FakeVfs::builder().dir("/src").dir("/out").build());
    let tmp = tempfile::tempdir().unwrap();
    let mut ws = workspace(&vfs);
    let engine = Arc::new(
        Engine::open_with_provider_identity(
            vfs.clone(),
            ProviderIdentity::new("fake:cli-submit-finalization"),
            Journal::open(tmp.path().join("queue.jsonl")).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    let mut session = queue_session(ws);
    let (reached, release) = engine.hold_terminal_finalization();
    let (tx, rx) = mpsc::channel();
    let waiting = tx.clone();
    session.terminal_wait_observer = Some(Box::new(move || {
        let _ = waiting.send(false);
    }));
    let worker = std::thread::spawn(move || {
        let (id, outcome) = session
            .submit_ops_request_with_outcome(
                JobRequest::CreateFile {
                    path: path("/out/new"),
                },
                ConflictPolicy::Fail,
                true,
            )
            .unwrap();
        outcome.unwrap();
        let _ = tx.send(true);
        (id, session.undo_status().unwrap())
    });
    reached.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(
        !rx.recv_timeout(Duration::from_secs(20)).unwrap(),
        "returned before the undo step was saved"
    );
    release.send(()).unwrap();
    let (id, undo) = worker.join().unwrap();
    assert_eq!(undo.source_job_id, Some(id));
}
