use super::*;

fn register(state: &mut DragStore, capture: u64, native: bool) -> u64 {
    let paths = if native {
        vec![if cfg!(windows) { "C:/a" } else { "/a" }.into()]
    } else {
        vec![]
    };
    state
        .prepare(paths, PaneSide::Right, capture, native)
        .unwrap()
}

#[test]
fn actual_drop_survives_native_end_then_claim_detaches_all_cleanup_authority() {
    let mut state = DragStore::default();
    let id = register(&mut state, 42, true);
    let source = state.take(id).unwrap();
    assert!(state.mark_drop(&source));
    assert_eq!(state.end(id), None, "drop callback won before native end");
    assert_eq!(state.claim(id).unwrap(), 42);
    assert_eq!(state.cancel(id), None, "request now owns SAME capture id");
    assert_eq!(state.end(id), None);
    assert_eq!(state.timeout(id, 42), None);
    let next = register(&mut state, 43, false);
    assert_eq!(state.cancel(id), None);
    assert_eq!(state.claim(next).unwrap(), 43);
}

#[test]
fn foreign_or_unaccepted_sources_cannot_claim_and_pending_timeout_is_exact() {
    let mut state = DragStore::default();
    let id = register(&mut state, 71, true);
    let source = state.take(id).unwrap();
    assert!(
        state.claim(id).is_err(),
        "active OS source is not an actual drop"
    );
    assert_eq!(
        state.timeout(id, 71),
        None,
        "held drags have no pending deadline"
    );
    let forged = Arc::new(Source {
        id,
        paths: source.paths.clone(),
        pane: source.pane,
        capture: 71,
        native: true,
    });
    assert!(
        !state.mark_drop(&forged),
        "id/path equality is not source authority"
    );
    assert!(state.mark_drop(&source));
    assert_eq!(state.timeout(id, 70), None);
    assert_eq!(state.timeout(id, 71), Some(71));
    assert!(state.claim(id).is_err());
    assert_eq!(state.cancel(id), None);
}

#[test]
fn pointer_claim_transfers_prepared_capture_and_cannot_start_native_or_be_released_by_old_owner() {
    let mut state = DragStore::default();
    let id = register(&mut state, 91, false);
    assert!(
        state.take(id).is_err(),
        "remote pointer rows cannot start an OS drag"
    );
    assert_eq!(state.claim(id).unwrap(), 91);
    assert_eq!(state.cancel(id), None);
    let next = register(&mut state, 92, true);
    let _source = state.take(next).unwrap();
    assert_eq!(state.end(next), Some(92));
    assert_eq!(state.cancel(next), None);
}

#[test]
fn canceled_actual_native_source_refuses_drop_instead_of_becoming_external_paths() {
    let mut state = DragStore::default();
    let id = register(&mut state, 113, true);
    let actual = state.take(id).unwrap();
    assert_eq!(state.cancel(id), Some(113));
    let mut event = Event::new(id, "drop");
    event.paths = Some(actual.paths.clone());
    event.record_drop(state.mark_drop(&actual));
    assert!(
        event.recorded,
        "actual internal provenance must never downgrade to external"
    );
    assert_eq!(
        event.kind, "error",
        "cancelled capture cannot dispatch a drop"
    );
    assert!(
        event.paths.is_none(),
        "refusal must not carry external-fallback payload"
    );
    assert!(event
        .error
        .as_ref()
        .is_some_and(|reason| reason.contains("expired")));
    assert!(state.claim(id).is_err());
}
