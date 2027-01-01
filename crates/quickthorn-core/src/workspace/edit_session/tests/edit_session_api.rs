use super::{source, Fixture};
use crate::{build_registry, default_keymap, handle_command, handle_query, to_api_event};
use quickthorn_api::{ApiError, Command, QueryResult};
use quickthorn_vfs::{VfsProvider, WriteOptions};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn sessions(fx: &mut Fixture) -> Vec<Value> {
    let registry = build_registry().expect("workspace registry");
    let keymap = default_keymap().expect("default keymap");
    let query = serde_json::from_value(json!("EditSessions")).expect("edit sessions wire query");
    let result = handle_query(Some(&mut fx.ws), &registry, &keymap, query)
        .expect("answer edit session query");
    serde_json::from_value(serde_json::to_value(result).unwrap()["EditSessions"].clone())
        .expect("edit session wire snapshots")
}

fn invoke(fx: &mut Fixture, action: &str, args: Value) -> Result<Option<QueryResult>, ApiError> {
    handle_command(
        &mut fx.ws,
        &build_registry().expect("workspace registry"),
        Command::Execute {
            id: format!("edit_session.{action}"),
            args,
            binding_chord: None,
        },
    )
}

fn settle(fx: &mut Fixture) {
    let job = fx.record().active_job_id.expect("queued write-back");
    fx.settle(job);
}

fn expect_state(fx: &mut Fixture, state: &str, dirty: bool, conflict: bool) {
    let records = sessions(fx);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["state"], state);
    assert_eq!(records[0]["dirty"], dirty);
    assert_eq!(records[0]["conflict"], conflict);
}

#[test]
fn query_reports_editor_saves_and_sync_publishes_to_the_source() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    expect_state(&mut fx, "clean", false, false);
    let snapshot = &sessions(&mut fx)[0];
    assert_eq!(snapshot["id"], record.id);
    assert_eq!(snapshot["source_path"], "/notes.txt");
    assert_eq!(snapshot["source_route"], json!(record.source_route));
    assert_eq!(
        snapshot["temp_path"],
        record.temp_file.to_string_lossy().as_ref()
    );
    std::fs::write(&record.temp_file, "local edit").unwrap();
    expect_state(&mut fx, "modified_pending_sync", true, false);
    invoke(&mut fx, "sync", json!({"id": record.id})).expect("publish local edit");
    settle(&mut fx);
    expect_state(&mut fx, "clean", false, false);
    assert_eq!(fx.remote(), b"local edit");
}

#[test]
fn sync_conflict_preserves_both_versions_until_forced() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    let mut writer = fx.vfs.write(&source(), WriteOptions::default()).unwrap();
    writer.write_all(b"external").unwrap();
    writer.finish().unwrap();
    std::fs::write(&record.temp_file, "local").unwrap();

    let error = invoke(&mut fx, "sync", json!({"id": record.id})).unwrap_err();
    assert_eq!(
        serde_json::to_value(error.kind).unwrap(),
        "edit_session_conflict"
    );
    expect_state(&mut fx, "conflict", true, true);
    assert!(sessions(&mut fx)[0]["last_error"].is_string());
    assert_eq!(fx.remote(), b"external");
    assert_eq!(std::fs::read(&record.temp_file).unwrap(), b"local");
    invoke(&mut fx, "sync", json!({"id": record.id, "force": true})).unwrap();
    settle(&mut fx);
    expect_state(&mut fx, "clean", false, false);
    assert_eq!(fx.remote(), b"local");
}

#[test]
fn discard_clears_dirty_edits_and_close_only_removes_them_when_allowed() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    for force in [false, true] {
        let record = if force { fx.open() } else { record.clone() };
        let dir = record.temp_file.parent().unwrap();
        std::fs::write(&record.temp_file, "local").unwrap();
        let error = invoke(&mut fx, "close", json!({"id": record.id})).unwrap_err();
        assert_eq!(error.kind, quickthorn_api::ApiErrorKind::InvalidArguments);
        assert!(dir.exists());
        expect_state(&mut fx, "modified_pending_sync", true, false);
        if !force {
            invoke(&mut fx, "discard", json!({"id": record.id})).unwrap();
            expect_state(&mut fx, "clean", false, false);
            assert_eq!(std::fs::read(&record.temp_file).unwrap(), b"original");
        }
        let args = if force {
            json!({"id": record.id, "force": true})
        } else {
            json!({"id": record.id})
        };
        invoke(&mut fx, "close", args).unwrap();
        assert!(sessions(&mut fx).is_empty());
        assert!(!dir.exists());
    }
}

fn next_invalidation(events: &crate::EventSubscription, after: u64) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let tagged = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("edit session invalidation");
        if let Some(event) = to_api_event(tagged) {
            let wire = serde_json::to_value(event).unwrap();
            if let Some(generation) = wire.pointer("/EditSessionsChanged/generation") {
                let generation = generation.as_u64().unwrap();
                assert!(generation > after);
                assert_eq!(
                    wire,
                    json!({"EditSessionsChanged": {"generation": generation}})
                );
                return generation;
            }
        }
    }
}

#[test]
fn editor_save_wakes_the_subscriber_without_a_query_or_poll() {
    let mut fx = Fixture::prompt();
    let events = fx.ws.subscribe();
    let record = fx.open();
    let opened = next_invalidation(&events, 0);
    fx.open();
    let reused = next_invalidation(&events, opened);

    let replacement = record.temp_file.with_extension("new");
    std::fs::write(&replacement, "editor save").unwrap();
    std::fs::rename(replacement, &record.temp_file).unwrap();
    next_invalidation(&events, reused);
    expect_state(&mut fx, "modified_pending_sync", true, false);
}

#[test]
fn session_commands_emit_invalidation_when_the_record_changes() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    // Test workspace emissions independently of notifications from filesystem writes.
    fx.ws
        .edit_sessions
        .get_mut(&record.id)
        .unwrap()
        .watch
        .stop();
    let events = fx.ws.subscribe();
    let opened = next_invalidation(&events, 0);
    std::fs::write(&record.temp_file, "local edit").unwrap();
    expect_state(&mut fx, "modified_pending_sync", true, false);
    let saved = next_invalidation(&events, opened);
    invoke(&mut fx, "sync", json!({"id": record.id})).unwrap();
    let syncing = next_invalidation(&events, saved);
    settle(&mut fx);
    let synced = next_invalidation(&events, syncing);
    expect_state(&mut fx, "clean", false, false);
    std::fs::write(&record.temp_file, "discard me").unwrap();
    expect_state(&mut fx, "modified_pending_sync", true, false);
    let dirty = next_invalidation(&events, synced);
    invoke(&mut fx, "discard", json!({"id": record.id})).unwrap();
    let discarded = next_invalidation(&events, dirty);
    invoke(&mut fx, "close", json!({"id": record.id})).unwrap();
    next_invalidation(&events, discarded);
    assert!(sessions(&mut fx).is_empty());
}

#[test]
fn recovering_dirty_orphans_invalidates_the_session_list() {
    let mut fx = Fixture::prompt();
    let base = fx.root.path().join("recovery");
    let file = super::create_private_session_file(
        &base,
        "dirty",
        "notes.txt",
        "/notes.txt",
        None,
        8,
        None,
        1024,
        &b"original"[..],
    )
    .unwrap();
    std::fs::write(file.file_path, "recover me").unwrap();
    let events = fx.ws.subscribe();
    fx.ws.set_edit_sessions_dir(base).unwrap();
    next_invalidation(&events, 0);
    expect_state(&mut fx, "recovered_dirty", true, false);
}
