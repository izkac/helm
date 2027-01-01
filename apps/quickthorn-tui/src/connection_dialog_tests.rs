use super::*;
use crossterm::event::{KeyCode, KeyEvent};

#[test]
fn connections_6_4_unavailable_parent_repairs_folder_without_authentication() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    let (server, _fixture, mut app) = authentication_fixture();
    std::fs::create_dir(server.root_path().join("existing")).expect("parent");
    std::fs::write(
        server.root_path().join("existing/parent.bin"),
        b"parent exact\0bytes",
    )
    .expect("marker");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    app.close_connection_manager();
    app.mode = UiMode::Normal;
    let live = app
        .shell
        .with_workspace(|ws, _, _| ws.column(PaneSide::Left).active().route());
    let (path, remote) = match live {
        quickthorn_api::PaneRoute::File {
            path,
            remote: Some(remote),
        } => (path, remote),
        other => panic!("actual mounted route: {other:?}"),
    };
    let mut remote = remote;
    match &mut remote {
        quickthorn_api::RemoteRouteIdentity::Sftp { relative_path, .. } => {
            *relative_path = "existing/missing".into()
        }
        _ => panic!("SFTP"),
    };
    for cause in [
        quickthorn_api::UnavailableCause::MissingFolder,
        quickthorn_api::UnavailableCause::AccessDenied,
    ] {
        app.shell
            .dispatch_command(Command::NavigateRoute {
                pane: PaneSide::Left,
                route: quickthorn_api::PaneRoute::Unavailable {
                    path: path.clone(),
                    remote: Some(remote.clone()),
                    cause,
                    has_cached_context: false,
                },
            })
            .expect("typed unavailable fixture");
        let before = app.workspace_snapshot().expect("retained unavailable");
        let attempts = app
            .shell
            .with_workspace(|ws, _, _| ws.connection_attempts().terminal().len());
        app.handle_key(KeyEvent::from(KeyCode::Char('c')));
        let text = buffer_text(&render_buffer(&mut app, 100, 24));
        assert!(
            text.contains("existing/missing"),
            "retained exact folder: {text}"
        );
        let result = app.handle_key(KeyEvent::from(KeyCode::Char('p')));
        assert!(
            matches!(result, FeedOutcome::Executed { .. }),
            "actual Parent action: {result:?}"
        );
        let after = app.workspace_snapshot().expect("actual repaired pane");
        assert_eq!(after.right, before.right);
        assert_ne!(after.left, before.left);
        assert_eq!(
            app.shell
                .with_workspace(|ws, _, _| ws.connection_attempts().terminal().len()),
            attempts,
            "folder repair does not reauthenticate"
        );
        app.shell.with_workspace(|ws, _, _| {
            let tab = ws.column(PaneSide::Left).active();
            let mut marker = tab.file().expect("live folder").path().clone();
            marker.push("parent.bin".into());
            assert_eq!(
                ws.vfs_provider()
                    .read(&marker)
                    .expect("real marker")
                    .read_to_end()
                    .expect("real bytes"),
                b"parent exact\0bytes"
            );
        });
    }
}

#[test]
fn connections_6_4_editor_rename_updates_captured_id() {
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    save_connection_fixture(&mut app, "original", "original.example");
    let before = app.query_connections().expect("records").remove(0);
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('e')));
    app.connections
        .as_mut()
        .expect("manager")
        .form
        .as_mut()
        .expect("editor")
        .nickname = "renamed".into();
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let after = app.query_connections().expect("fresh records");
    assert_eq!(after.len(), 1, "edit must not create another shortcut");
    assert_eq!(after[0].id, before.id);
    assert_eq!(after[0].nickname, "renamed");
    assert_eq!(after[0].host, before.host);
}

#[test]
fn connections_6_4_forget_uses_captured_id_after_label_replacement() {
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    save_connection_fixture(&mut app, "original", "original.example");
    let before = app.query_connections().expect("records").remove(0);
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('d')));
    app.dispatch_execute(
        "connections.rename",
        serde_json::json!({"id":before.id,"name":"moved label"}),
    )
    .expect("other consumer rename");
    save_connection_fixture(&mut app, "original", "decoy.example");
    let decoy = app
        .query_connections()
        .expect("records")
        .into_iter()
        .find(|row| row.host == "decoy.example")
        .expect("distinct record");
    app.handle_key(KeyEvent::from(KeyCode::Char('y')));
    let after = app.query_connections().expect("fresh records");
    assert!(
        after.iter().all(|row| row.id != before.id),
        "forget must remove captured record even after its label moves"
    );
    assert!(
        after
            .iter()
            .any(|row| row.id == decoy.id && row.host == "decoy.example"),
        "replacement label must survive"
    );
}

#[test]
fn connections_6_4_editor_keeps_unedited_drift_and_clears_optional_root() {
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    save_connection_fixture(&mut app, "draft", "original.example");
    let before = app.query_connections().expect("record").remove(0);
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('e')));
    app.connections
        .as_mut()
        .expect("manager")
        .form
        .as_mut()
        .expect("editor")
        .remote_root = None;
    app.dispatch_execute(
        "connections.update",
        serde_json::json!({"id":before.id,"host":"other-consumer.example"}),
    )
    .expect("other consumer endpoint edit");
    app.refresh_connections();
    assert!(app
        .connections
        .as_ref()
        .expect("manager")
        .form
        .as_ref()
        .expect("dirty draft survives")
        .remote_root
        .is_none());
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let after = app.query_connections().expect("fresh record").remove(0);
    assert_eq!(after.id, before.id);
    assert_eq!(
        after.host, "other-consumer.example",
        "unchanged fields use keep rather than stale full replacement"
    );
    assert_eq!(after.remote_root, None, "explicit clear differs from keep");
}

#[test]
fn connections_6_4_smb_editor_preserves_protocol_and_edits_share_with_field_input() {
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    app.dispatch_execute(
        "connections.create",
        serde_json::json!({"nickname":"SMB","kind":"smb","host":"nas.example","share":"Old"}),
    )
    .expect("SMB record");
    let before = app.query_connections().expect("record").remove(0);
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('e')));
    for _ in 0..7 {
        app.handle_key(KeyEvent::from(KeyCode::Tab));
    }
    for _ in 0..3 {
        app.handle_key(KeyEvent::from(KeyCode::Backspace));
    }
    for character in "New q share".chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let after = app.query_connections().expect("fresh record").remove(0);
    assert_eq!(after.id, before.id);
    assert_eq!(after.kind, quickthorn_api::ConnectionKind::Smb);
    assert_eq!(after.share.as_deref(), Some("New q share"));
    assert_eq!(after.host, before.host);
}

fn authentication_fixture() -> (
    quickthorn_vfs::sftp_fixture::FixtureServer,
    tempfile::TempDir,
    crate::test_support::IsolatedApp,
) {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_USER};
    let server = FixtureServer::start(&[(
        "actual-marker.bin",
        FixtureNode::File(b"captured remote\0bytes\n"),
    )]);
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    server.write_known_hosts(app.shell.known_hosts_path().expect("owned trust"));
    app.dispatch_execute("connections.create", serde_json::json!({"nickname":"actual","kind":"sftp","host":server.addr().ip().to_string(),"port":server.addr().port(),"username":FIXTURE_USER,"remote_root":"/"})).expect("saved record");
    (server, fixture, app)
}

#[test]
fn connections_6_4_password_default_off_uses_addressed_attempt_and_real_remote_bytes() {
    use quickthorn_platform::credentials::{sftp_account, CredentialStore, SFTP_SERVICE};
    use quickthorn_vfs::sftp_fixture::{FIXTURE_PASS, FIXTURE_USER};
    let (server, _fixture, mut app) = authentication_fixture();
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let account = sftp_account(
        FIXTURE_USER,
        &server.addr().ip().to_string(),
        server.addr().port(),
    );
    assert!(
        !app.shell
            .fake_credentials()
            .expect("fixture credentials")
            .has(SFTP_SERVICE, &account)
            .expect("credential state"),
        "remember is explicitly off by default"
    );
    let row = app.query_connections().expect("fresh record").remove(0);
    assert!(row.connected);
    app.shell.with_workspace(|ws, _, _| {
        let terminal = ws
            .connection_attempts()
            .terminal()
            .into_iter()
            .find(|attempt| attempt.endpoint.host == server.addr().ip().to_string())
            .expect("actual attempt");
        assert!(
            terminal.attempt < (1u64 << 63),
            "production UI must use caller-addressed Begin rather than legacy routed IDs"
        );
        let root = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("remote route")
            .path();
        let mut target = root.clone();
        target.push("actual-marker.bin".into());
        let mut reader = ws
            .vfs_provider()
            .read(&target)
            .expect("real mounted provider");
        let bytes = reader.read_to_end().expect("marker read");
        assert_eq!(bytes, b"captured remote\0bytes\n");
    });
}

#[test]
fn connections_6_4_password_submit_refuses_changed_original_tab_before_begin() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    let (_server, fixture, mut app) = authentication_fixture();
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    app.shell.with_workspace_mut(|ws, reg| {
        reg.dispatch(
            ws,
            "locations.browse_network",
            serde_json::json!({"pane":"left"}),
        )
        .expect("other consumer changes original tab")
    });
    let changed = app.workspace_snapshot().expect("changed workspace");
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    let outcome = app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert!(
        matches!(outcome, FeedOutcome::Failed { .. }),
        "stale captured target must refuse before Begin: {outcome:?}"
    );
    assert_eq!(app.workspace_snapshot().expect("still same"), changed);
    assert!(!app.query_connections().expect("record")[0].connected);
    assert!(app
        .shell
        .with_workspace(|ws, _, _| ws.connection_attempts().terminal().is_empty()));
    assert!(fixture.path().exists());
}

#[test]
fn connections_6_4_locations_entrance_and_explicit_consent_reach_original_pane() {
    use crossterm::event::KeyModifiers;
    use quickthorn_platform::credentials::{sftp_account, CredentialStore, SFTP_SERVICE};
    use quickthorn_vfs::sftp_fixture::{FIXTURE_PASS, FIXTURE_USER};
    let (server, _fixture, mut app) = authentication_fixture();
    assert!(matches!(
        app.route_resolved_command(
            "panel.drive_menu".into(),
            serde_json::json!({"pane":"left"})
        ),
        FeedOutcome::Executed { .. }
    ));
    for character in "actual".chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT));
    let entrance = app
        .network_connection_entry
        .clone()
        .expect("actual Locations capture");
    assert!(entrance.saved_id.is_some());
    let right = app.workspace_snapshot().expect("before").right;
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    app.handle_key(KeyEvent::from(KeyCode::Tab));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let id = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt_id
        .expect("actual addressed id");
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let account = sftp_account(
        FIXTURE_USER,
        &server.addr().ip().to_string(),
        server.addr().port(),
    );
    assert!(app
        .shell
        .fake_credentials()
        .expect("fixture store")
        .has(SFTP_SERVICE, &account)
        .expect("explicit remembered state"));
    let after = app.workspace_snapshot().expect("after");
    assert_eq!(after.right, right);
    assert_eq!(after.left.active_tab, entrance.tab);
    assert!(app.shell.with_workspace(|ws, _, _| ws
        .connection_attempts()
        .terminal_attempt(id)
        .expect("same attempt")
        .connection
        .is_ok()));
    assert!(app
        .connections
        .as_ref()
        .expect("manager")
        .pending_connect()
        .is_none());
}

#[test]
fn connections_6_4_unknown_host_displays_complete_actual_evidence() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    let (_server, _fixture, mut app) = authentication_fixture();
    let trust = app
        .shell
        .known_hosts_path()
        .expect("owned trust")
        .to_path_buf();
    std::fs::write(&trust, b"").expect("unknown isolated host");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let key = app
        .connections
        .as_ref()
        .expect("manager")
        .presented_key
        .clone()
        .expect("typed actual key");
    let text = buffer_text(&render_buffer(&mut app, 120, 36));
    assert!(
        text.contains(&key.algorithm),
        "actual algorithm must be displayed"
    );
    assert!(
        text.contains(&key.fingerprint),
        "complete actual fingerprint must be displayed"
    );
    assert!(text.contains("Trust"));
    assert_eq!(std::fs::read(&trust).expect("still unknown"), b"");
    app.handle_key(KeyEvent::from(KeyCode::Char('y')));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    assert!(app.query_connections().expect("record")[0].connected);
    assert!(!std::fs::read(&trust)
        .expect("learned actual key")
        .is_empty());
}

#[test]
fn connections_6_4_folder_retry_uses_observed_attempt_and_preserves_other_halves() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server = FixtureServer::start(&[
        ("denied", FixtureNode::File(b"denied file")),
        ("sibling.bin", FixtureNode::File(b"sibling\0unchanged")),
    ]);
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    server.write_known_hosts(app.shell.known_hosts_path().expect("owned trust"));
    app.dispatch_execute("connections.create",serde_json::json!({"nickname":"folder","host":server.addr().ip().to_string(),"port":server.addr().port(),"username":FIXTURE_USER,"remote_root":"/denied"})).expect("record");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let before = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .clone()
        .expect("observed attempt");
    assert!(before
        .terminal
        .as_ref()
        .expect("terminal")
        .folder
        .as_ref()
        .expect("folder")
        .unavailable
        .is_some());
    let workspace = app.workspace_snapshot().expect("before retry");
    std::fs::remove_file(server.root_path().join("denied")).expect("replace fixture file");
    std::fs::create_dir(server.root_path().join("denied")).expect("recover fixture folder");
    let outcome = app.handle_key(KeyEvent::from(KeyCode::Char('l')));
    assert!(
        matches!(outcome,FeedOutcome::Executed {ref id} if id=="connections.attempt.retry_listing"),
        "actual retry action required: {outcome:?}"
    );
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let after = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .clone()
        .expect("same attempt");
    assert_eq!(after.attempt, before.attempt);
    assert_eq!(after.generation, before.generation);
    let old = before.terminal.expect("old terminal");
    let new = after.terminal.expect("new terminal");
    assert_eq!(new.connection, old.connection);
    assert_eq!(new.open, old.open);
    assert_eq!(new.save, old.save);
    assert_eq!(new.keychain, old.keychain);
    assert!(new
        .folder
        .expect("actual recovered folder")
        .unavailable
        .is_none());
    assert_eq!(
        app.workspace_snapshot().expect("retry navigates nothing"),
        workspace
    );
    assert_eq!(
        std::fs::read(server.root_path().join("sibling.bin")).expect("sibling bytes"),
        b"sibling\0unchanged"
    );
}

struct ConnectionDrives(std::sync::Arc<std::sync::Mutex<Vec<quickthorn_platform::drives::DriveEntry>>>);
impl quickthorn_platform::drives::DriveProbe for ConnectionDrives {
    fn probe(&self) -> quickthorn_platform::drives::DriveSnapshot {
        quickthorn_platform::drives::DriveSnapshot {
            entries: self.0.lock().expect("fixture drives").clone(),
            errors: Vec::new(),
        }
    }
}
struct HeldConnectionOs {
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}
impl quickthorn_platform::opener::SystemOpener for HeldConnectionOs {
    fn open(&self, _: &std::path::Path) -> Result<(), quickthorn_platform::opener::OpenerError> {
        panic!("unexpected OS path open")
    }
    fn open_url(&self, _: &str) -> Result<(), quickthorn_platform::opener::OpenerError> {
        panic!("unexpected OS URL open")
    }
    fn invoke_wait(
        &self,
        _: &[String],
        _: std::time::Duration,
    ) -> Result<(), quickthorn_platform::opener::OpenerError> {
        self.entered.send(()).expect("actual OS handoff entered");
        self.release
            .lock()
            .expect("gate")
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("release OS handoff");
        Ok(())
    }
}

#[test]
fn connections_6_4_stop_waiting_cancels_exact_observer_and_late_mount_cannot_navigate() {
    use std::sync::{Arc, Mutex};
    let fixture = fixture();
    let remote = fixture.path().join("late-share");
    std::fs::create_dir(&remote).expect("owned late root");
    std::fs::write(remote.join("late.bin"), b"late mount truth").expect("marker");
    let mut app = open_app(fixture.path());
    let drives = Arc::new(Mutex::new(Vec::new()));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_drive_cache(quickthorn_platform::drives::DriveCache::new(Box::new(
            ConnectionDrives(Arc::clone(&drives)),
        )));
        ws.set_system_opener(Arc::new(HeldConnectionOs {
            entered: entered_tx,
            release: Mutex::new(release_rx),
        }));
    });
    app.dispatch_execute(
        "connections.create",
        serde_json::json!({"nickname":"OS","kind":"smb","host":"late.example","share":"Public"}),
    )
    .expect("record");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !app.shell.with_workspace(|ws, _, _| {
        [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
            ws.column(side)
                .active()
                .file()
                .is_ok_and(|file| file.session().is_complete())
        })
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "baseline listings did not settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let before = app.workspace_snapshot().expect("before");
    let begin = app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    assert!(
        matches!(begin, FeedOutcome::Executed { .. }),
        "OS Begin admission must be real: {begin:?}"
    );
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("real held OS worker");
    app.refresh_attempt_notice();
    let id = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt_id
        .expect("addressed attempt");
    assert!(app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .as_ref()
        .expect("observed")
        .pending
        .is_some());
    let text = buffer_text(&render_buffer(&mut app, 80, 24));
    let stop = app.handle_key(KeyEvent::from(KeyCode::Esc));
    drives.lock().expect("drives").push(smb_network_drive(
        &remote,
        "Late Public",
        "late.example",
        "Public",
    ));
    release_tx.send(()).expect("release OS");
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    let after = app
        .workspace_snapshot()
        .expect("after cancelled late handoff");
    assert_eq!(
        after, before,
        "late exact mount cannot navigate an abandoned dialog"
    );
    assert!(matches!(stop,FeedOutcome::Executed {ref id} if id=="connections.attempt.cancel"));
    assert!(
        text.contains("Stop waiting") && text.contains("system window may remain"),
        "actual OS scope must be disclosed"
    );
    app.shell.with_workspace(|ws, _, _| {
        assert!(matches!(
            ws.connection_attempts()
                .terminal_attempt(id)
                .expect("exact terminal")
                .connection,
            Err(quickthorn_core::ConnectionAttemptFailure::Cancelled)
        ));
        assert!(ws
            .list_locations(true)
            .iter()
            .any(|location| location.root == remote));
    });
    assert_eq!(
        std::fs::read(remote.join("late.bin")).expect("mount bytes"),
        b"late mount truth"
    );
}

#[test]
fn connections_6_4_changed_key_has_no_accept_and_preserves_all_exact_state() {
    use quickthorn_vfs::sftp_fixture::{FixtureServer, FIXTURE_PASS};
    let (server, _fixture, mut app) = authentication_fixture();
    let foreign = FixtureServer::start(&[]);
    let known = app
        .shell
        .known_hosts_path()
        .expect("owned trust")
        .to_path_buf();
    write_foreign_task_4_3_key(&server, &foreign, &known);
    let trust = std::fs::read(&known).expect("foreign pinned bytes");
    let saved = std::fs::read(connections_path(&app)).expect("saved bytes");
    let before = app.workspace_snapshot().expect("before");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let snapshot = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .clone()
        .expect("addressed result");
    assert!(matches!(
        snapshot.terminal.as_ref().expect("terminal").connection,
        quickthorn_api::ConnectionOutcome::Failed {
            failure: quickthorn_api::ConnectionAttemptFailureKind::HostKeyMismatch,
            ..
        }
    ));
    let attempts = app
        .shell
        .with_workspace(|ws, _, _| ws.connection_attempts().terminal().len());
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::Char('y'))),
        FeedOutcome::Ignored
    );
    assert_eq!(
        app.connections.as_ref().expect("manager").attempt.as_ref(),
        Some(&snapshot)
    );
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.connection_attempts().terminal().len()),
        attempts
    );
    assert_eq!(std::fs::read(&known).expect("same trust"), trust);
    assert_eq!(
        std::fs::read(connections_path(&app)).expect("same records"),
        saved
    );
    assert_eq!(app.workspace_snapshot().expect("same panes"), before);
    assert!(!app.query_connections().expect("record")[0].connected);
    assert!(app
        .connections
        .as_ref()
        .expect("manager")
        .pending_connect()
        .is_none());
}

#[test]
fn connections_6_4_trust_facts_remain_inspectable_at_minimum_geometry() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    let (_server, _fixture, mut app) = authentication_fixture();
    std::fs::write(app.shell.known_hosts_path().expect("trust"), b"").expect("unknown");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let key = app
        .connections
        .as_ref()
        .expect("manager")
        .presented_key
        .clone()
        .expect("actual key");
    for theme in [
        ThemeChoice::System,
        ThemeChoice::Dark,
        ThemeChoice::Light,
        ThemeChoice::NightQuickthorn,
    ] {
        let command:Command=serde_json::from_value(serde_json::json!({"UpdateSettings":{"theme":match theme {ThemeChoice::System=>"system",ThemeChoice::Dark=>"dark",ThemeChoice::Light=>"light",ThemeChoice::NightQuickthorn=>"night-quickthorn"}}})).expect("actual typed settings shape");
        app.shell.dispatch_command(command).expect("actual theme");
        app.connections
            .as_ref()
            .expect("manager")
            .inspect_scroll
            .set(0);
        let mut pages = String::new();
        for _ in 0..40 {
            let buffer = render_buffer(&mut app, 24, 6);
            let text = buffer_text(&buffer);
            assert!(
                text.contains("y Trust"),
                "fixed safe actions at24x6: {text}"
            );
            assert!(buffer
                .content()
                .iter()
                .all(|cell| !cell.symbol().chars().any(char::is_control)));
            pages.push_str(&text);
            app.handle_key(KeyEvent::from(KeyCode::PageDown));
        }
        for line in presentation::wrap(&format!("Fingerprint: {}", key.fingerprint), 22) {
            assert!(pages.contains(&line),"each full actual fingerprint chunk remains reachable: {line}; actual pages: {pages}");
        }
    }
}

#[derive(Debug)]
struct RetryCredentialFixture {
    inner: quickthorn_platform::credentials::FakeCredentialStore,
    failing: std::sync::atomic::AtomicBool,
    writes: std::sync::atomic::AtomicUsize,
}
impl quickthorn_platform::credentials::CredentialStore for RetryCredentialFixture {
    fn get(&self, service: &str, account: &str) -> quickthorn_platform::credentials::Result<String> {
        self.inner.get(service, account)
    }
    fn has(&self, service: &str, account: &str) -> quickthorn_platform::credentials::Result<bool> {
        self.inner.has(service, account)
    }
    fn delete(&self, service: &str, account: &str) -> quickthorn_platform::credentials::Result<()> {
        self.inner.delete(service, account)
    }
    fn set(
        &self,
        service: &str,
        account: &str,
        secret: &str,
    ) -> quickthorn_platform::credentials::Result<()> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(quickthorn_platform::credentials::CredentialError::Backend {
                service: service.into(),
                account: account.into(),
                reason: "fixture keychain write refused".into(),
            });
        }
        self.inner.set(service, account, secret)
    }
}

#[test]
fn connections_6_4_keychain_retry_requires_fresh_consent_and_keeps_connection() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    use std::sync::{atomic::Ordering, Arc};
    let (_server, _fixture, mut app) = authentication_fixture();
    let store = Arc::new(RetryCredentialFixture {
        inner: Default::default(),
        failing: true.into(),
        writes: 0.into(),
    });
    app.shell
        .with_workspace_mut(|ws, _| ws.set_credential_store(store.clone()));
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    app.handle_key(KeyEvent::from(KeyCode::Tab));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let before = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .clone()
        .expect("attempt");
    let original = before.terminal.as_ref().expect("terminal");
    assert!(matches!(
        original.connection,
        quickthorn_api::ConnectionOutcome::Connected { .. }
    ));
    assert!(matches!(
        original.keychain,
        Some(quickthorn_api::KeychainOutcome::Failed { .. })
    ));
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    store.failing.store(false, Ordering::SeqCst);
    app.handle_key(KeyEvent::from(KeyCode::Char('k')));
    assert_eq!(
        store.writes.load(Ordering::SeqCst),
        1,
        "opening consent does not write"
    );
    app.handle_key(KeyEvent::from(KeyCode::Esc));
    assert_eq!(
        store.writes.load(Ordering::SeqCst),
        1,
        "declining keeps storage off"
    );
    app.handle_key(KeyEvent::from(KeyCode::Char('k')));
    app.handle_key(KeyEvent::from(KeyCode::Char('y')));
    let after = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .as_ref()
        .expect("same addressed attempt");
    assert_eq!(after.attempt, before.attempt);
    let terminal = after.terminal.as_ref().expect("terminal");
    assert!(matches!(
        terminal.keychain,
        Some(quickthorn_api::KeychainOutcome::Stored)
    ));
    assert_eq!(terminal.connection, original.connection);
    assert_eq!(terminal.open, original.open);
    assert_eq!(terminal.folder, original.folder);
    assert_eq!(terminal.save, original.save);
    assert_eq!(store.writes.load(Ordering::SeqCst), 2);
}

#[test]
fn connections_6_4_connect_draft_save_failure_and_retry_save_are_separate() {
    use quickthorn_platform::credentials::{sftp_account, CredentialStore, SFTP_SERVICE};
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server =
        FixtureServer::start(&[("save-marker", FixtureNode::File(b"saved connection bytes"))]);
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    server.write_known_hosts(app.shell.known_hosts_path().expect("owned trust"));
    app.shell
        .fake_credentials()
        .expect("fixture")
        .set(
            SFTP_SERVICE,
            &sftp_account(
                FIXTURE_USER,
                &server.addr().ip().to_string(),
                server.addr().port(),
            ),
            FIXTURE_PASS,
        )
        .expect("seed fake credential");
    let blocked = fixture.path().join("blocked");
    std::fs::write(&blocked, b"owned blocked fixture").expect("block store");
    let path = blocked.join("connections.toml");
    app.shell
        .with_workspace_mut(|ws, _| ws.set_connection_store(quickthorn_core::ConnectionStore::at(&path)));
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('n')));
    app.connections.as_mut().expect("manager").form = Some(crate::connections::ConnectionForm {
        transport: Default::default(),
        nickname: "new saved".into(),
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.into(),
        remote_root: Some("/".into()),
        auto_reconnect: false,
        auth: Default::default(),
        key_file: String::new(),
    });
    app.handle_key(KeyEvent::from(KeyCode::F(4)));
    let begin = app.handle_key(KeyEvent::from(KeyCode::F(9)));
    assert!(
        matches!(begin,FeedOutcome::Executed {ref id} if id=="connections.attempt.begin"),
        "actual Connect and open from draft: {begin:?}"
    );
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let before = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .clone()
        .expect("attempt");
    let original = before.terminal.as_ref().expect("terminal");
    assert!(matches!(
        original.connection,
        quickthorn_api::ConnectionOutcome::Connected { .. }
    ));
    assert!(matches!(
        original.save,
        Some(quickthorn_api::SaveOutcome::Failed { .. })
    ));
    std::fs::remove_file(&blocked).expect("unblock owned fixture file");
    std::fs::create_dir(&blocked).expect("store dir");
    let saved = app.handle_key(KeyEvent::from(KeyCode::Char('s')));
    assert!(matches!(saved,FeedOutcome::Executed {ref id} if id=="connections.attempt.retry_save"));
    let after = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .as_ref()
        .expect("same attempt");
    assert_eq!(after.attempt, before.attempt);
    let terminal = after.terminal.as_ref().expect("terminal");
    let id = match &terminal.save {
        Some(quickthorn_api::SaveOutcome::Saved { id: Some(id) }) => id,
        _ => panic!("actual saved ID required"),
    };
    let row = app
        .query_connections()
        .expect("fresh readback")
        .into_iter()
        .find(|row| &row.id == id)
        .expect("persisted actual record");
    assert_eq!(row.nickname, "new saved");
    assert!(row.connected);
    assert_eq!(terminal.connection, original.connection);
    assert_eq!(terminal.open, original.open);
    assert_eq!(terminal.keychain, original.keychain);
    assert_eq!(terminal.folder, original.folder);
    assert!(path.exists());
    assert!(!std::fs::read_to_string(&path)
        .expect("TOML")
        .contains(FIXTURE_PASS));
    let saved_id = id.clone();
    app.dispatch_execute(
        "connections.rename",
        serde_json::json!({"id":saved_id,"name":"other consumer renamed"}),
    )
    .expect("fresh current record");
    let bytes = std::fs::read(&path).expect("current record bytes");
    app.connections.as_mut().expect("manager").attempt = Some(before);
    let stale = app.handle_key(KeyEvent::from(KeyCode::Char('s')));
    assert!(matches!(stale,FeedOutcome::Failed {..}),"already successful current save half must not be repeated from an old observation: {stale:?}");
    assert_eq!(std::fs::read(&path).expect("no repeated save"), bytes);
}

#[test]
fn connections_6_4_dirty_editor_escape_defaults_to_keep_draft() {
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    save_connection_fixture(&mut app, "dirty", "dirty.example");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('e')));
    app.handle_key(KeyEvent::from(KeyCode::Char('q')));
    let before = app.connections.as_ref().expect("manager").form.clone();
    app.handle_key(KeyEvent::from(KeyCode::Esc));
    assert_eq!(
        app.connections.as_ref().expect("manager").form,
        before,
        "dirty cancellation first asks to discard"
    );
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(
        app.connections.as_ref().expect("manager").form,
        before,
        "default action keeps draft"
    );
    app.handle_key(KeyEvent::from(KeyCode::Char('y')));
    assert!(app.connections.as_ref().expect("manager").form.is_none());
    assert_eq!(
        app.query_connections().expect("unchanged record")[0].nickname,
        "dirty"
    );
}

#[test]
fn connections_6_4_reconnect_uses_retained_endpoint_not_selected_neighbor() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    let (server, _fixture, mut app) = authentication_fixture();
    save_connection_fixture(&mut app, "neighbor", "decoy.example");
    let remote = quickthorn_api::RemoteRouteIdentity::Sftp {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: quickthorn_vfs::sftp_fixture::FIXTURE_USER.into(),
        root: "/".into(),
        relative_path: "".into(),
    };
    app.shell
        .dispatch_command(Command::NavigateRoute {
            pane: PaneSide::Left,
            route: quickthorn_api::PaneRoute::Unavailable {
                path: "/retained".into(),
                remote: Some(remote),
                cause: quickthorn_api::UnavailableCause::MissingCredentials,
                has_cached_context: false,
            },
        })
        .expect("actual typed retained endpoint");
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    let neighbor = app
        .query_connections()
        .expect("records")
        .into_iter()
        .find(|row| row.host == "decoy.example")
        .expect("neighbor");
    app.connections
        .as_mut()
        .expect("manager")
        .select_id(&neighbor.id);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    assert_eq!(
        app.connections
            .as_ref()
            .expect("manager")
            .auth_record
            .as_ref()
            .expect("captured endpoint")
            .host,
        server.addr().ip().to_string(),
        "retained endpoint wins over selected neighbor"
    );
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    assert!(
        app.query_connections()
            .expect("readback")
            .into_iter()
            .find(|row| row.host == server.addr().ip().to_string())
            .expect("actual endpoint")
            .connected
    );
    assert!(
        !app.query_connections()
            .expect("readback")
            .into_iter()
            .find(|row| row.id == neighbor.id)
            .expect("neighbor preserved")
            .connected
    );
}

#[test]
fn connections_6_4_pending_replacement_cancels_original_observer() {
    use std::sync::{Arc, Mutex};
    let fixture = fixture();
    let remote = fixture.path().join("replacement-share");
    std::fs::create_dir(&remote).expect("owned root");
    let mut app = open_app(fixture.path());
    let drives = Arc::new(Mutex::new(Vec::new()));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_drive_cache(quickthorn_platform::drives::DriveCache::new(Box::new(
            ConnectionDrives(Arc::clone(&drives)),
        )));
        ws.set_system_opener(Arc::new(HeldConnectionOs {
            entered: entered_tx,
            release: Mutex::new(release_rx),
        }));
    });
    app.dispatch_execute("connections.create",serde_json::json!({"nickname":"replace","kind":"smb","host":"replace.example","share":"Public"})).expect("saved");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    let before = app.workspace_snapshot().expect("before");
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("held actual OS worker");
    app.refresh_attempt_notice();
    let id = app
        .connections
        .as_ref()
        .expect("old manager")
        .attempt_id
        .expect("original attempt");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    drives.lock().expect("drive").push(smb_network_drive(
        &remote,
        "replacement",
        "replace.example",
        "Public",
    ));
    release_tx.send(()).expect("release");
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    let cancelled = app.shell.with_workspace(|ws, _, _| {
        matches!(
            ws.connection_attempts()
                .terminal_attempt(id)
                .expect("original terminal")
                .connection,
            Err(quickthorn_core::ConnectionAttemptFailure::Cancelled)
        )
    });
    assert!(
        cancelled,
        "replacing the owning dialog abandons the original observer"
    );
    assert_eq!(
        app.workspace_snapshot()
            .expect("late mount cannot steal pane"),
        before
    );
    assert!(app
        .connections
        .as_ref()
        .expect("replacement manager")
        .attempt_id
        .is_none());
}

#[test]
fn connections_6_4_form_full_escaped_fields_are_inspectable_across_resize() {
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('n')));
    let host = "very-long-界-endpoint\nwith-control-and-full-suffix.example";
    app.connections
        .as_mut()
        .expect("manager")
        .form
        .as_mut()
        .expect("form")
        .host = host.into();
    app.handle_key(KeyEvent::from(KeyCode::Tab));
    let mut pages = String::new();
    for _ in 0..25 {
        let buffer = render_buffer(&mut app, 24, 6);
        assert!(buffer
            .content()
            .iter()
            .all(|cell| !cell.symbol().chars().any(char::is_control)));
        pages.push_str(&buffer_text(&buffer));
        app.handle_key(KeyEvent::from(KeyCode::PageDown));
    }
    for part in presentation::wrap(&format!("[>] Host: {}", presentation::escape(host)), 22) {
        assert!(
            pages.contains(&part),
            "full escaped form chunk remains inspectable: {part}"
        );
    }
    app.handle_key(KeyEvent::new(
        KeyCode::Char('Q'),
        crossterm::event::KeyModifiers::SHIFT,
    ));
    assert_eq!(
        app.connections
            .as_ref()
            .expect("manager")
            .form
            .as_ref()
            .expect("form")
            .host,
        format!("{host}Q")
    );
    render_buffer(&mut app, 80, 24);
    render_buffer(&mut app, 23, 5);
    assert!(app.connections.as_ref().expect("manager").form.is_some());
}

struct PaneRecoveryFixture {
    inner: std::sync::Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
    retry: std::sync::Mutex<Option<quickthorn_vfs::ProviderRecoveryRef>>,
    stops: std::sync::atomic::AtomicUsize,
}
impl quickthorn_vfs::VfsProvider for PaneRecoveryFixture {
    fn kind(&self) -> quickthorn_vfs::ProviderKind {
        self.inner.kind()
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn metadata(&self, path: &quickthorn_vfs::VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.inner.metadata(path)
    }
    fn list(
        &self,
        path: &quickthorn_vfs::VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, opts)
    }
    fn read(&self, path: &quickthorn_vfs::VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(path)
    }
    fn recovery_attempt(&self, _: &quickthorn_vfs::VPath) -> Option<quickthorn_vfs::ProviderRecoveryRef> {
        *self.retry.lock().expect("fixture retry")
    }
    fn stop_recovery_attempt(
        &self,
        _: &quickthorn_vfs::VPath,
        id: u64,
    ) -> quickthorn_vfs::ProviderRecoveryOutcome {
        let mut retry = self.retry.lock().expect("fixture retry");
        if retry.is_some_and(|retry| retry.attempt_id == id) {
            *retry = None;
            self.stops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            quickthorn_vfs::ProviderRecoveryOutcome::Stopped
        } else {
            quickthorn_vfs::ProviderRecoveryOutcome::UnknownOrStale
        }
    }
}

#[test]
fn connections_6_4_live_provider_stop_discloses_actual_shared_tabs() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    use std::sync::{atomic::Ordering, Arc, Mutex};
    let (_server, _fixture, mut app) = authentication_fixture();
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    app.close_connection_manager();
    app.mode = UiMode::Normal;
    let (root, route, inner) = app.shell.with_workspace(|ws, _, _| {
        let tab = ws.column(PaneSide::Left).active();
        let root = tab.file().expect("actual mount").path().clone();
        let inner = ws
            .mounted_provider()
            .resolve(&root)
            .expect("actual provider")
            .0;
        (root, tab.route(), inner)
    });
    let provider = Arc::new(PaneRecoveryFixture {
        inner,
        retry: Mutex::new(Some(quickthorn_vfs::ProviderRecoveryRef {
            attempt_id: 71,
            generation: 3,
            stage: quickthorn_vfs::ProviderRecoveryStage::Waiting,
            next_retry_in: Some(std::time::Duration::from_millis(2500)),
        })),
        stops: 0.into(),
    });
    app.shell
        .with_workspace_mut(|ws, _| ws.mounted_provider().mount(root.clone(), provider.clone()));
    app.shell
        .dispatch_command(Command::NavigateRoute {
            pane: PaneSide::Right,
            route,
        })
        .expect("same real mounted endpoint");
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    let text = buffer_text(&render_buffer(&mut app, 100, 24));
    assert!(
        text.contains("Provider retry #71") && text.contains("2500 ms (observed)"),
        "actual typed retry detail: {text}"
    );
    {
        let mut retry = provider.retry.lock().expect("fixture retry state");
        let retry = retry.as_mut().expect("running retry");
        retry.stage = quickthorn_vfs::ProviderRecoveryStage::Reconnecting;
        retry.next_retry_in = None;
    }
    app.handle_events(std::iter::empty());
    let text = buffer_text(&render_buffer(&mut app, 100, 24));
    assert!(
        text.contains("Reconnecting")
            && text.contains("Next retry: unknown")
            && !text.contains("2500 ms"),
        "current typed stage must replace historical delay: {text}"
    );
    let stop = app.handle_key(KeyEvent::from(KeyCode::Char('s')));
    assert!(
        matches!(stop, FeedOutcome::Executed { .. }),
        "actual Stop: {stop:?}"
    );
    assert_eq!(provider.stops.load(Ordering::SeqCst), 1);
    let result = app
        .connections
        .as_ref()
        .expect("manager")
        .recovery_stop
        .as_ref()
        .expect("actual Stop result");
    assert_eq!(result.outcome, quickthorn_api::RecoveryStopOutcome::Stopped);
    assert_eq!(result.affected_tabs.total, 2);
    assert_eq!(result.affected_jobs.total, 0);
    app.handle_key(KeyEvent::from(KeyCode::Char('s')));
    assert_eq!(
        provider.stops.load(Ordering::SeqCst),
        1,
        "settled state does not claim another Stop"
    );
    let mut marker = root;
    marker.push("actual-marker.bin".into());
    app.shell.with_workspace(|ws, _, _| {
        assert_eq!(
            ws.vfs_provider()
                .read(&marker)
                .expect("real mounted marker")
                .read_to_end()
                .expect("bytes"),
            b"captured remote\0bytes\n"
        )
    });
}

#[test]
fn connections_6_4_open_uses_rendered_current_target_and_only_available_actions() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    let (_server, _fixture, mut app) = authentication_fixture();
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !app.shell.with_workspace(|ws, _, _| {
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("mounted source")
            .session()
            .is_complete()
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "initial named listing must settle before snapshot"
        );
        std::thread::yield_now();
    }
    let text = buffer_text(&render_buffer(&mut app, 100, 24));
    app.shell
        .with_workspace_mut(|ws, _| ws.toggle_active_side());
    let before = app.workspace_snapshot().expect("changed current target");
    let result = app.handle_key(KeyEvent::from(KeyCode::Char('o')));
    assert!(
        matches!(result, FeedOutcome::Failed { .. }),
        "undisplayed current-target change must refuse: {result:?}"
    );
    assert_eq!(
        app.workspace_snapshot().expect("unchanged refused panes"),
        before
    );
    assert!(
        !text.contains("l Listing") && !text.contains("s Save") && !text.contains("k Remember"),
        "successful halves cannot advertise retry actions: {text}"
    );
    render_buffer(&mut app, 100, 24);
    let result = app.handle_key(KeyEvent::from(KeyCode::Char('o')));
    assert!(matches!(result, FeedOutcome::Executed { .. }));
    let after = app.workspace_snapshot().expect("deliberate current pane");
    assert_eq!(after.left, before.left);
    assert_ne!(after.right, before.right);
}

#[test]
fn connections_6_4_prompt_bounds_styles_and_fixed_actions_are_real_cells() {
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    save_connection_fixture(&mut app, "prompt", "prompt.example");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for theme in [
        ThemeChoice::System,
        ThemeChoice::Dark,
        ThemeChoice::Light,
        ThemeChoice::NightQuickthorn,
    ] {
        let command:Command=serde_json::from_value(serde_json::json!({"UpdateSettings":{"theme":match theme {ThemeChoice::System=>"system",ThemeChoice::Dark=>"dark",ThemeChoice::Light=>"light",ThemeChoice::NightQuickthorn=>"night-quickthorn"}}})).expect("typed theme");
        app.shell.dispatch_command(command).expect("current theme");
        let buffer = render_buffer(&mut app, 80, 24);
        assert_eq!(buffer[(4, 3)].symbol(), "┌", "72x18 centered prompt bounds");
        let small = render_buffer(&mut app, 24, 6);
        let text = buffer_text(&small);
        assert!(
            text.contains("Enter Connect") && text.contains("Esc Cancel"),
            "fixed complete safe actions: {text}"
        );
        for cell in small
            .content()
            .iter()
            .filter(|cell| !cell.symbol().trim().is_empty())
        {
            assert!(
                !cell.modifier.contains(Modifier::DIM),
                "essential prompt text cannot be redundantly dimmed"
            );
        }
    }
}

#[derive(Clone)]
struct CatalogueOsFixture {
    drives: std::sync::Arc<std::sync::Mutex<Vec<quickthorn_platform::drives::DriveEntry>>>,
    root: std::path::PathBuf,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl quickthorn_platform::opener::SystemOpener for CatalogueOsFixture {
    fn open(&self, _: &std::path::Path) -> Result<(), quickthorn_platform::opener::OpenerError> {
        panic!("unexpected native file launch")
    }
    fn open_url(&self, _: &str) -> Result<(), quickthorn_platform::opener::OpenerError> {
        panic!("unexpected URL launch")
    }
    fn invoke_wait(
        &self,
        _: &[String],
        _: std::time::Duration,
    ) -> Result<(), quickthorn_platform::opener::OpenerError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.drives.lock().expect("drive").push(smb_network_drive(
            &self.root,
            "catalogue share",
            "catalogue.example",
            "Public",
        ));
        Ok(())
    }
}

#[test]
fn connections_6_4_unsupported_smb_catalogue_refuses_without_native_work() {
    use std::sync::{atomic::AtomicUsize, atomic::Ordering, Arc, Mutex};
    let fixture = fixture();
    let root = fixture.path().join("catalogue-root");
    std::fs::create_dir(&root).expect("root");
    std::fs::write(root.join("catalogue.bin"), b"catalogue exact bytes").expect("marker");
    let mut app = open_app(fixture.path());
    let drives = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_drive_cache(quickthorn_platform::drives::DriveCache::new(Box::new(
            ConnectionDrives(drives.clone()),
        )));
        ws.set_system_opener(Arc::new(CatalogueOsFixture {
            drives,
            root: root.clone(),
            calls: calls.clone(),
        }));
    });
    app.dispatch_execute("connections.create",serde_json::json!({"nickname":"exact SMB","kind":"smb","host":"catalogue.example","share":"Public"})).expect("record");
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("actual network");
    let row = app.shell.with_workspace(|ws, reg, map| {
        match handle_query(
            Some(ws),
            reg,
            map,
            Query::NetworkCatalogue {
                view: quickthorn_api::NetworkRouteView::SavedConnected,
                query: Default::default(),
            },
        )
        .expect("actual catalogue")
        {
            QueryResult::NetworkCatalogue(quickthorn_api::CatalogueResult::Window(page)) => page
                .rows
                .into_iter()
                .find(|row| {
                    row.host == "catalogue.example" && row.share.as_deref() == Some("Public")
                })
                .expect("exact row"),
            _ => panic!("actual window"),
        }
    });
    assert!(
        !row.capabilities.connect_supported,
        "actual catalogue availability, not inferred OS support"
    );
    app.shell
        .dispatch_command(Command::SetCatalogueCursor {
            pane: PaneSide::Left,
            cursor: Some(row.id),
        })
        .expect("actual row selection");
    let before = app.workspace_snapshot().expect("before");
    render_buffer(&mut app, 80, 24);
    let outcome = app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert!(
        matches!(outcome, FeedOutcome::Failed { .. }),
        "genuine unavailable transport refuses: {outcome:?}"
    );
    assert!(app.connections.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(app.workspace_snapshot().expect("no pane mutation"), before);
    assert!(app.query_jobs().expect("no jobs").is_empty());
    assert_eq!(
        std::fs::read(root.join("catalogue.bin")).expect("unchanged bytes"),
        b"catalogue exact bytes"
    );
}

#[test]
fn connections_6_4_discovered_sftp_endpoint_prefills_editor_and_reads_actual_marker() {
    use quickthorn_platform::discovery::*;
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server = FixtureServer::start(&[(
        "discovered.bin",
        FixtureNode::File(b"discovered endpoint\0bytes"),
    )]);
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    server.write_known_hosts(app.shell.known_hosts_path().expect("owned trust"));
    save_connection_fixture(&mut app, "decoy", "decoy.example");
    let records = std::fs::read(connections_path(&app)).expect("before records");
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_discovery_probe(std::sync::Arc::new(FakeDiscovery::with_services(vec![
            DiscoveredService {
                instance_name: "display name is not endpoint".into(),
                service_type: SERVICE_TYPE_SFTP_SSH.into(),
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                txt: Default::default(),
            },
        ])))
    });
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    app.shell
        .dispatch_command(Command::NavigateRoute {
            pane: PaneSide::Left,
            route: quickthorn_api::PaneRoute::Network {
                view: quickthorn_api::NetworkRouteView::Nearby,
                filter: String::new(),
                cursor: None,
            },
        })
        .expect("Nearby");
    app.dispatch_execute(
        "locations.refresh_discovery",
        serde_json::json!({"subscriber":711}),
    )
    .expect("actual discovery");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let row = loop {
        let row = app.shell.with_workspace(|ws, _, _| {
            match ws
                .network_catalogue(quickthorn_api::NetworkRouteView::Nearby, &Default::default())
                .expect("actual nearby")
            {
                quickthorn_api::CatalogueResult::Window(page) => page
                    .rows
                    .into_iter()
                    .find(|row| row.protocol == quickthorn_api::CatalogueProtocol::Sftp),
                _ => None,
            }
        });
        if let Some(row) = row {
            break row;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "actual discovery must publish"
        );
        std::thread::yield_now();
    };
    app.shell
        .dispatch_command(Command::SetCatalogueCursor {
            pane: PaneSide::Left,
            cursor: Some(row.id.clone()),
        })
        .expect("exact row");
    let before = app.workspace_snapshot().expect("original route");
    render_buffer(&mut app, 80, 24);
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    let form = app
        .connections
        .as_ref()
        .expect("captured manager")
        .form
        .as_ref()
        .expect("actual endpoint editor");
    assert_eq!(form.host, row.host);
    assert_eq!(form.port, server.addr().port());
    assert!(
        form.username.is_empty(),
        "discovery did not supply an account"
    );
    assert_eq!(
        app.network_connection_entry
            .as_ref()
            .expect("capture")
            .endpoint
            .as_ref(),
        Some(&row)
    );
    for _ in 0..3 {
        app.handle_key(KeyEvent::from(KeyCode::Tab));
    }
    for character in FIXTURE_USER.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    let admission = app.handle_key(KeyEvent::from(KeyCode::F(9)));
    assert!(matches!(admission, FeedOutcome::Executed { .. }));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    assert!(
        matches!(
            app.connections.as_ref().expect("manager").prompt,
            Some(NestedPrompt::Password { .. })
        ),
        "actual CredentialsRequired must settle before typing into password input"
    );
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    app.shell
        .with_workspace_mut(|ws, _| ws.settle_pending_attempts(std::time::Duration::from_secs(10)));
    app.refresh_attempt_notice();
    let after = app.workspace_snapshot().expect("actual endpoint opened");
    assert_eq!(after.right, before.right);
    assert_ne!(after.left, before.left);
    assert_eq!(
        std::fs::read(connections_path(&app)).expect("save default off"),
        records
    );
    app.shell.with_workspace(|ws, _, _| {
        let mut marker = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("mounted actual endpoint")
            .path()
            .clone();
        marker.push("discovered.bin".into());
        assert_eq!(
            ws.vfs_provider()
                .read(&marker)
                .expect("actual remote file")
                .read_to_end()
                .expect("bytes"),
            b"discovered endpoint\0bytes"
        );
    });
}

#[test]
fn connections_6_4_typed_causes_cannot_bypass_refusal_or_guess_an_endpoint() {
    let fixture = fixture();
    let mut app = open_app(fixture.path());
    save_connection_fixture(&mut app, "decoy", "decoy.example");
    let bytes = std::fs::read(connections_path(&app)).expect("saved bytes");
    for cause in [
        quickthorn_api::UnavailableCause::UnresolvedEndpoint,
        quickthorn_api::UnavailableCause::RejectedTrust,
        quickthorn_api::UnavailableCause::MissingFolder,
        quickthorn_api::UnavailableCause::AccessDenied,
    ] {
        app.shell
            .dispatch_command(Command::NavigateRoute {
                pane: PaneSide::Left,
                route: quickthorn_api::PaneRoute::Unavailable {
                    path: "/retained/remote".into(),
                    remote: None,
                    cause,
                    has_cached_context: false,
                },
            })
            .expect("actual typed route");
        let before = app.workspace_snapshot().expect("retained state");
        app.handle_key(KeyEvent::from(KeyCode::Char('c')));
        render_buffer(&mut app, 24, 6);
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        let action = app.handle_key(KeyEvent::from(KeyCode::Char('c')));
        assert!(matches!(action,FeedOutcome::Failed {..}),"back to Saved must not bypass typed cause or guess selected neighbor: {cause:?} {action:?}");
        assert!(app
            .connections
            .as_ref()
            .expect("manager")
            .auth_record
            .is_none());
        assert_eq!(app.workspace_snapshot().expect("no route mutation"), before);
        assert_eq!(
            std::fs::read(connections_path(&app)).expect("no save"),
            bytes
        );
        assert!(app
            .shell
            .with_workspace(|ws, _, _| ws.connection_attempts().pending().is_empty()
                && ws.connection_attempts().terminal().is_empty()));
        app.close_connection_manager();
        app.mode = UiMode::Normal;
    }
}

#[test]
fn connections_6_4_prior_owned_notice_never_authorizes_selected_record_and_expires() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    let (server, _fixture, mut app) = authentication_fixture();
    save_connection_fixture(&mut app, "bravo", "remote.example");
    let other = register_fixture_remote(&app, false);
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    settle_task_6_4_connection_ui(&mut app);
    let own = app
        .connections
        .as_ref()
        .expect("manager")
        .attempt
        .clone()
        .expect("owned terminal");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    let selected = app
        .query_connections()
        .expect("records")
        .into_iter()
        .find(|row| row.nickname == "bravo")
        .expect("other record");
    app.connections
        .as_mut()
        .expect("manager")
        .select_id(&selected.id);
    let manager = app.connections.as_ref().expect("manager");
    let notice = project_connections(manager, ConnectionLayout::for_size(80, 24))
        .notice
        .expect("exact owned prior notice");
    assert!(
        notice.contains(&format!("Attempt {}", own.attempt))
            && notice.contains(&server.addr().ip().to_string())
    );
    assert!(
        manager.attempt_id.is_none()
            && manager.attempt.is_none()
            && manager.auth_record.is_none()
            && manager.auth_origin_id.is_none()
            && manager.prompt.is_none()
            && manager.form.is_none()
            && !manager.remember_secret
            && manager.pending_connect().is_none(),
        "read-only prior notice restores no action/secret authority"
    );
    let before = app
        .workspace_snapshot()
        .expect("before selected record Open");
    let opened = app.handle_key(KeyEvent::from(KeyCode::Char('o')));
    assert!(matches!(opened,FeedOutcome::Executed {ref id} if id=="locations.open"));
    let after = app.workspace_snapshot().expect("actual selected target");
    assert_eq!(after.right, before.right);
    app.shell.with_workspace(|ws, _, _| {
        let tab = ws.column(PaneSide::Left).active();
        assert_eq!(
            tab.file().expect("live other mount").path(),
            &quickthorn_vfs::VPath::from_os_path(&other.root).expect("other root")
        );
        let mut marker = tab.file().expect("file").path().clone();
        marker.push("remote-marker.txt".into());
        assert_eq!(
            ws.vfs_provider()
                .read(&marker)
                .expect("other actual marker")
                .read_to_end()
                .expect("bytes"),
            vec![0; 7]
        );
    });
    for id in 1000..1129 {
        app.dispatch_execute("connections.attempt.begin",serde_json::json!({"attempt":id,"action":"save_only","kind":"sftp","host":"retention.fixture","save":{"nickname":"retention fixture","kind":"sftp","host":"retention.fixture","username":"fixture-user"}})).expect("registered no-network terminal retention");
    }
    app.shell.with_workspace(|ws, _, _| {
        assert!(
            ws.connection_attempts()
                .terminal_attempt(own.attempt)
                .is_none(),
            "actual bounded registry evicted old owner"
        )
    });
    // Reuse the evicted public ID through another caller. The remembered
    // immutable generation must not adopt this unrelated result.
    app.dispatch_execute("connections.attempt.begin",serde_json::json!({"attempt":own.attempt,"action":"save_only","kind":"sftp","host":"unrelated.fixture","save":{"nickname":"unrelated fixture","kind":"sftp","host":"unrelated.fixture","username":"fixture-user"}})).expect("registered foreign ID reuse");
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    let manager = app.connections.as_ref().expect("manager");
    let notice = project_connections(manager, ConnectionLayout::for_size(80, 24))
        .notice
        .expect("truthful expired prior result");
    assert!(notice.contains("expired") && !notice.contains("unrelated.fixture"));
    assert!(manager.attempt_id.is_none() && manager.attempt.is_none() && manager.prompt.is_none());
}

#[test]
fn connections_6_4_open_manager_does_not_adopt_reused_attempt() {
    use quickthorn_vfs::sftp_fixture::FIXTURE_PASS;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;

    let (server, _fixture, mut app) = authentication_fixture();
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    for character in FIXTURE_PASS.chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    settle_task_6_4_connection_ui(&mut app);
    let own = app
        .connections
        .as_ref()
        .expect("manager stays open on its own attempt")
        .attempt
        .clone()
        .expect("owned observation");
    let owned_id = own.attempt;
    let owned_generation = own.generation;
    let owned_host = own.endpoint.host.clone();
    let owned_port = own.endpoint.port;
    assert_eq!(
        app.connections
            .as_ref()
            .and_then(|manager| manager.attempt_id),
        Some(owned_id)
    );
    assert_eq!(owned_host, server.addr().ip().to_string());
    assert_eq!(owned_port, server.addr().port());

    let mut filler = owned_id;
    let mut admitted = 0u64;
    let eviction_cap = app.shell.with_workspace(|ws, _, _| {
        u64::try_from(ws.connection_attempts().terminal().len()).unwrap_or(u64::MAX)
            + u64::try_from(quickthorn_core::MAX_RETAINED_ATTEMPTS).unwrap_or(u64::MAX)
            + 1
    });
    loop {
        let still_owned = app.shell.with_workspace(|ws, _, _| {
            ws.connection_attempts()
                .terminal_attempt(owned_id)
                .is_some()
        });
        if !still_owned {
            break;
        }
        assert!(
            admitted < eviction_cap,
            "registry did not evict the owned terminal"
        );
        filler = filler.saturating_add(1);
        let occupied = app.shell.with_workspace(|ws, _, _| {
            let attempts = ws.connection_attempts();
            attempts.pending_attempt(filler).is_some()
                || attempts.terminal_attempt(filler).is_some()
        });
        if occupied {
            continue;
        }
        let host = format!("retention-{admitted}.fixture");
        app.dispatch_execute(
            "connections.attempt.begin",
            serde_json::json!({
                "attempt": filler,
                "action": "save_only",
                "kind": "sftp",
                "host": host,
                "save": {
                    "nickname": format!("retention {admitted}"),
                    "kind": "sftp",
                    "host": host,
                    "username": "fixture-user"
                }
            }),
        )
        .expect("retention filler");
        admitted += 1;
    }
    assert!(admitted > 0, "eviction must drop the owned terminal");
    assert_eq!(
        app.connections
            .as_ref()
            .and_then(|manager| manager.attempt_id),
        Some(owned_id),
        "open dialog still addresses the evicted attempt"
    );
    assert_eq!(
        app.connections
            .as_ref()
            .and_then(|manager| { manager.attempt.as_ref().map(|snapshot| snapshot.generation) }),
        Some(owned_generation),
        "open dialog still holds the admission it first observed"
    );

    let listener = TcpListener::bind("127.0.0.1:0").expect("stall listener");
    let foreign_addr = listener.local_addr().expect("listener address");
    let foreign_host = foreign_addr.ip().to_string();
    let foreign_port = foreign_addr.port();
    let foreign_user = "foreign-pending-user";
    let foreign_endpoint = format!("{foreign_host}:{foreign_port}");
    assert_ne!(
        (foreign_host.as_str(), foreign_port, foreign_user),
        (
            owned_host.as_str(),
            owned_port,
            own.endpoint.username.as_str()
        )
    );
    let (release_tx, release_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let held = listener.accept();
        let _ = release_rx.recv_timeout(Duration::from_secs(5));
        drop(held);
    });
    app.dispatch_execute(
        "connections.attempt.begin",
        serde_json::json!({
            "attempt": owned_id,
            "kind": "sftp",
            "host": foreign_host,
            "port": foreign_port,
            "username": foreign_user,
            "password": "pending-hold",
            "remote_root": "/foreign-pending"
        }),
    )
    .expect("reused id stays pending");
    let foreign = app
        .shell
        .with_workspace(|ws, _, _| ws.connection_attempts().pending_attempt(owned_id))
        .expect("foreign admission must still be pending before the open dialog polls");
    assert_ne!(foreign.generation, owned_generation);
    assert_eq!(foreign.endpoint.host, foreign_host);
    assert_eq!(foreign.endpoint.port, foreign_port);
    assert_eq!(foreign.endpoint.username, foreign_user);
    let foreign_generation = foreign.generation;

    app.observe_captured_attempt();

    let manager = app.connections.as_ref().expect("manager still open");
    let notice = project_connections(manager, ConnectionLayout::for_size(100, 30))
        .notice
        .unwrap_or_default();
    assert!(
        !notice.contains(&foreign_endpoint) && !notice.contains(foreign_user),
        "open dialog must not display the reused endpoint: {notice}"
    );
    assert_ne!(
        manager.attempt.as_ref().map(|snapshot| snapshot.generation),
        Some(foreign_generation),
        "open dialog adopted admission generation {foreign_generation}"
    );
    assert!(
        manager.attempt_id.is_none()
            && manager.attempt.is_none()
            && manager.prompt.is_none()
            && manager.pending_connect().is_none()
            && !manager.remember_secret
            && manager.presented_key.is_none(),
        "expiry clears the attempt, prompt, secrets, and actions"
    );
    let screen = buffer_text(&render_buffer(&mut app, 100, 30));
    assert!(
        !screen.contains(foreign_user) && !screen.contains(&foreign_endpoint),
        "screen must not show the reused occupant: {screen}"
    );

    app.close_connection_manager();
    let pending = app
        .shell
        .with_workspace(|ws, _, _| ws.connection_attempts().pending_attempt(owned_id))
        .expect("expiry must not cancel the pending occupant");
    assert_eq!(pending.generation, foreign_generation);
    assert_eq!(pending.endpoint.host, foreign_host);
    assert_eq!(pending.endpoint.port, foreign_port);
    assert_eq!(pending.endpoint.username, foreign_user);
    let _ = release_tx.send(());
}
