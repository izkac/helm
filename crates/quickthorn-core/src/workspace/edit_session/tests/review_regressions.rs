use super::*;
use crate::{build_registry, default_keymap, handle_query, SessionStore, SettingsStore};
use quickthorn_api::{Query, QueryResult};

fn mounts() -> MountTable {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(builder().build()));
    mounts
}

fn orphan(base: &Path, id: &str, dirty: bool) {
    let copy = create_private_session_file(
        &base.join("edit-sessions"),
        id,
        "notes.txt",
        "/notes.txt",
        None,
        8,
        None,
        1024,
        &b"original"[..],
    )
    .unwrap();
    if dirty {
        std::fs::write(copy.file_path, "recover me").unwrap();
    }
}

fn seed_orphans(base: &Path) {
    orphan(base, "clean", false);
    orphan(base, "dirty", true);
}

fn assert_recovered(ws: &mut Workspace, base: &Path) {
    assert!(!base.join("edit-sessions/clean").exists());
    let response = handle_query(
        Some(ws),
        &build_registry().unwrap(),
        &default_keymap().unwrap(),
        Query::EditSessions,
    )
    .unwrap();
    let QueryResult::EditSessions(records) = response else {
        panic!("expected edit sessions, saw {response:?}");
    };
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, "dirty");
    assert_eq!(
        records[0].state,
        quickthorn_api::EditSessionState::RecoveredDirty
    );
    assert!(records[0].dirty);
    assert_eq!(
        std::fs::read(base.join("edit-sessions/dirty/notes.txt")).unwrap(),
        b"recover me"
    );
}

#[test]
fn new_workspace_with_settings_recovers_orphans_before_first_edit() {
    let temp = tempfile::tempdir().unwrap();
    seed_orphans(temp.path());
    let mut ws = Workspace::new_with_settings(
        mounts(),
        VPath::root(),
        VPath::root(),
        Some(SettingsStore::at(temp.path().join("settings.toml"))),
    )
    .unwrap();
    assert_recovered(&mut ws, temp.path());
}

#[test]
fn opening_a_saved_session_recovers_orphans_before_first_edit() {
    let temp = tempfile::tempdir().unwrap();
    seed_orphans(temp.path());
    let store = SessionStore::at(temp.path().join("session.toml"));
    store.save(&crate::Session::default()).unwrap();
    let mut ws = Workspace::open_from_session(mounts(), store, VPath::root()).unwrap();
    assert_recovered(&mut ws, temp.path());
}

#[test]
fn restoring_a_workspace_recovers_orphans_before_first_edit() {
    let temp = tempfile::tempdir().unwrap();
    seed_orphans(temp.path());
    let store = SessionStore::at(temp.path().join("session.toml"));
    store.save(&crate::Session::default()).unwrap();
    let mut ws = Workspace::new(mounts(), VPath::root(), VPath::root()).unwrap();
    ws.restore_session_with_auto_reconnect(store, VPath::root(), None)
        .unwrap();
    assert_recovered(&mut ws, temp.path());
}

#[test]
fn attaching_settings_notifies_only_if_orphans_were_recovered() {
    for dirty in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        orphan(temp.path(), "leftover", dirty);
        let mut ws = Workspace::new(mounts(), VPath::root(), VPath::root()).unwrap();
        let events = ws.subscribe();
        ws.set_settings_store(SettingsStore::at(temp.path().join("settings.toml")));
        assert_eq!(ws.edit_sessions().len(), usize::from(dirty));
        let base = temp.path().join("edit-sessions");
        assert_eq!(base.join("leftover").exists(), dirty);
        // The recovered file's watcher may add notices of its own by now.
        assert_eq!(startup_invalidations(&ws, &events) > 0, dirty);
    }
}

fn startup_invalidations(ws: &Workspace, events: &crate::EventSubscription) -> usize {
    // The bus fans out asynchronously. A marker sent after setup tells us
    // when it has delivered all startup invalidations, including none.
    let marker = crate::TaggedEvent::RecoveryChanged {
        generation: u64::MAX,
    };
    ws.global_event_sender().send(marker.clone()).unwrap();
    let mut invalidations = 0;
    loop {
        let event = events.recv_timeout(Duration::from_secs(30)).unwrap();
        if event == marker {
            return invalidations;
        }
        if matches!(event, crate::TaggedEvent::EditSessionsChanged { .. }) {
            invalidations += 1;
        }
    }
}

#[test]
fn stalled_upload_checks_the_source_again_before_publishing() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    std::fs::write(&record.temp_file, "local edit").unwrap();
    let (stall, gate) = FaultRule::hang(OpKind::Write);
    fx.vfs.schedule(stall.on_path(&source()));
    let job = fx.ws.sync_edit_session(&record.id, false).unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    fx.vfs.clear_faults();
    let external = (|| {
        let mut writer = fx.vfs.write(&source(), WriteOptions::default())?;
        writer.write_all(b"external")?;
        writer.finish()
    })();
    gate.release();
    assert!(entered, "publish job did not reach its write");
    external.unwrap();
    fx.settle(job);
    assert_eq!(fx.remote(), b"external");
    assert_eq!(std::fs::read(&record.temp_file).unwrap(), b"local edit");
    let conflicted = fx.record();
    assert_eq!(conflicted.state, EditSessionState::Conflict);
    assert!(conflicted.conflict && conflicted.dirty);

    let job = fx.ws.sync_edit_session(&record.id, true).unwrap();
    fx.settle(job);
    assert_eq!(fx.remote(), b"local edit");
    assert_eq!(fx.record().state, EditSessionState::Clean);
}

#[test]
fn discard_preserves_local_bytes_when_source_is_offline() {
    for op in [OpKind::Metadata, OpKind::Read] {
        let mut fx = Fixture::prompt();
        let record = fx.open();
        std::fs::write(&record.temp_file, "local edit").unwrap();
        fx.vfs.schedule(
            FaultRule::fail(
                op,
                VfsError::Io {
                    message: "offline".into(),
                },
            )
            .on_path(&source()),
        );
        let error = fx.ws.discard_edit_session(&record.id).unwrap_err();
        assert!(matches!(error, CoreError::Vfs(VfsError::Io { .. })));
        assert_eq!(std::fs::read(&record.temp_file).unwrap(), b"local edit");
        assert!(fx.ws.has_dirty_edit_sessions());
    }
}

#[test]
fn discarding_when_source_exceeds_cap_preserves_local_bytes() {
    let mut fx = Fixture::new(builder(), RemoteEditSyncMode::Prompt, 8);
    let record = fx.open();
    std::fs::write(&record.temp_file, "keep me").unwrap();
    let mut writer = fx.vfs.write(&source(), WriteOptions::default()).unwrap();
    writer.write_all(b"remote is now much larger").unwrap();
    writer.finish().unwrap();
    let error = fx.ws.discard_edit_session(&record.id).unwrap_err();
    assert!(matches!(
        error,
        CoreError::EditSession(EditSessionError::SizeLimit { limit: 8, .. })
    ));
    assert_eq!(std::fs::read(&record.temp_file).unwrap(), b"keep me");
}

#[test]
fn sync_rejects_an_oversized_local_edit_even_when_forced() {
    for force in [false, true] {
        let mut fx = Fixture::new(builder(), RemoteEditSyncMode::Prompt, 8);
        let record = fx.open();
        std::fs::write(&record.temp_file, "local edit").unwrap();
        let error = fx.ws.sync_edit_session(&record.id, force).unwrap_err();
        assert!(matches!(
            error,
            CoreError::EditSession(EditSessionError::SizeLimit { limit: 8, .. })
        ));
        assert!(fx.ws.engine().unwrap().jobs().is_empty());
        assert_eq!(fx.remote(), b"original");
        assert_eq!(std::fs::read(&record.temp_file).unwrap(), b"local edit");
    }
}
