use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

struct R12Calendar {
    calls: std::sync::atomic::AtomicUsize,
    block_at: usize,
    entered: std::sync::mpsc::SyncSender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}
impl quickthorn_core::LocalCalendar for R12Calendar {
    fn snapshot(&self) -> Result<quickthorn_core::LocalDate, quickthorn_core::LocalDateError> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if call == self.block_at {
            self.entered.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
        }
        quickthorn_core::LocalDate::new(2026, 11, 6)
    }
}

fn r12_key(app: &mut App, code: KeyCode) -> FeedOutcome {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn r12_render(app: &mut App) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 32)).unwrap();
    let frame = terminal.draw(|f| app.draw(f)).unwrap();
    frame
        .buffer
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn r12_pump(app: &mut App, ready: impl Fn(&mut App) -> bool) {
    r12_pump_mut(app, ready);
}

fn r12_pump_mut(app: &mut App, mut ready: impl FnMut(&mut App) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        app.handle_events([]);
        r12_render(app);
        if ready(app) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{}", r12_render(app));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn group7_r12_copy_preview_supersedes_confirming_finish() {
    assert_r12_preview_supersedes_finish(TransferOperation::Copy, true, false, false);
}

#[test]
fn group7_r12_move_preview_supersedes_confirming_finish() {
    assert_r12_preview_supersedes_finish(TransferOperation::Move, true, false, false);
}

#[test]
fn group7_r12_copy_preview_supersedes_validation_finish() {
    assert_r12_preview_supersedes_finish(TransferOperation::Copy, false, false, false);
}

#[test]
fn group7_r12_move_preview_supersedes_validation_finish() {
    assert_r12_preview_supersedes_finish(TransferOperation::Move, false, false, false);
}

#[test]
fn group7_r12_preview_cancels_the_actual_retired_core_owner() {
    assert_r12_preview_supersedes_finish(TransferOperation::Copy, true, true, false);
}

#[test]
fn group7_r12_busy_preview_retires_old_confirmation_before_retry() {
    assert_r12_preview_supersedes_finish(TransferOperation::Copy, true, false, true);
}

fn assert_r12_preview_supersedes_finish(
    operation: TransferOperation,
    confirming: bool,
    observe_cancelled_outcome: bool,
    block_new_preview: bool,
) {
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let stores = tempfile::tempdir().unwrap();
    let a = temp.path().join("2026");
    let b = temp.path().join("2030");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    std::fs::write(temp.path().join("chosen.txt"), b"R12 chosen payload").unwrap();
    let target = |path: &std::path::Path| {
        quickthorn_core::favorite_local_target(
            &quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(path).unwrap()).unwrap(),
        )
    };
    let target_a = target(&a);
    let target_b = target(&b);
    let store_path = stores.path().join("hotlist.toml");
    let store = quickthorn_core::FavoriteStore::at(&store_path);
    let mut record = quickthorn_api::FavoriteRecord::folder(
        "date",
        "Date destination",
        quickthorn_api::FavoriteTarget::Template {
            template: format!(
                "{}/{{yyyy}}",
                temp.path().to_string_lossy().replace('\\', "/")
            ),
        },
    );
    record.alias = Some("date".into());
    store
        .mutate(None, quickthorn_api::FavoriteMutation::Add { record })
        .unwrap();
    let bytes = std::fs::read(&store_path).unwrap();
    let mut app = crate::test_support::open_isolated_app(temp.path());
    // A Mac may report the files made above late, and the panes then read the
    // folder again. Start once that has been over for a moment.
    let mut seen = Vec::new();
    let mut quiet_since = std::time::Instant::now();
    r12_pump_mut(&mut app, |app| {
        let now: Vec<_> = app.shell.with_workspace(|ws, _, _| {
            [PaneSide::Left, PaneSide::Right]
                .iter()
                .map(|side| {
                    let session = ws.column(*side).active().file().unwrap().session();
                    (session.is_complete(), session.generation())
                })
                .collect()
        });
        if now != seen {
            seen = now;
            quiet_since = std::time::Instant::now();
        }
        let quiet = if cfg!(target_os = "macos") { 1000 } else { 0 };
        seen.iter().all(|(complete, _)| *complete)
            && quiet_since.elapsed() >= Duration::from_millis(quiet)
    });
    app.shell.with_workspace_mut(|ws, _| {
        ws.attach_hotlist_store(store).unwrap();
        ws.set_local_calendar(Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
            quickthorn_core::LocalDate::new(2026, 11, 6),
        )));
        ws.select_by_pattern("chosen.txt").unwrap();
    });
    r12_key(
        &mut app,
        if operation == TransferOperation::Copy {
            KeyCode::F(5)
        } else {
            KeyCode::F(6)
        },
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    for ch in "@date/".chars() {
        r12_key(&mut app, KeyCode::Char(ch));
    }
    r12_key(&mut app, KeyCode::F(9));
    let ready = |app: &mut App, expected: &quickthorn_api::FavoriteTarget| {
        app.field_resolution.is_none()
            && app.transfer_worker.is_none()
            && app.transfer_pick.is_none()
            && app.transfer_dialog.as_ref().is_some_and(|d| {
                !d.confirming
                    && !d.dirty
                    && d.validation.as_ref().is_some_and(|v| {
                        v.refusal.is_none()
                            && v.alias
                                .as_ref()
                                .is_some_and(|alias| alias.target == *expected)
                    })
            })
    };
    r12_pump(&mut app, |app| ready(app, &target_a));
    let workspace = app.workspace_snapshot().unwrap();
    let context = app.query_folder_context().unwrap();
    let chosen = app
        .shell
        .with_workspace(|ws, _, _| ws.capture_chosen_scope().unwrap());
    let draft = serde_json::to_value(&app.transfer_dialog.as_ref().unwrap().draft).unwrap();

    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(R12Calendar {
            calls: Default::default(),
            block_at: if confirming { 2 } else { 3 },
            entered: entered_tx,
            release: Mutex::new(release_rx),
        }));
    });
    r12_key(
        &mut app,
        if confirming {
            KeyCode::Enter
        } else {
            KeyCode::F(9)
        },
    );
    r12_pump(&mut app, |app| {
        app.transfer_pick.as_ref().is_some_and(|pick| {
            matches!(&pick.stage, PickStage::Finish { interpretation, .. } if interpretation.is_some() == confirming)
        }) && entered_rx.try_recv().is_ok()
    });
    let old = app.transfer_pick.as_ref().unwrap();
    let (old_owner, old_revision) = (old.owner, old.revision);
    let PickStage::Finish {
        outcome,
        interpretation,
    } = &old.stage
    else {
        unreachable!()
    };
    assert_eq!(interpretation.is_some(), confirming);
    assert_eq!(outcome.destination_text(), "@date/");
    assert!(outcome.dynamic_resolution().is_some());
    let (_proxy_sender, proxy_receiver) = mpsc::sync_channel(1);
    // One separate case observes the real worker's typed cancellation result.
    // The other domain cases leave the original receiver completely untouched.
    let original_reply = observe_cancelled_outcome.then(|| {
        std::mem::replace(
            &mut app.transfer_pick.as_mut().unwrap().receiver,
            proxy_receiver,
        )
    });
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
            quickthorn_core::LocalDate::new(2030, 2, 3),
        )));
    });
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite {
                id: "date".into(),
                side: None,
            },
            context: None,
            generation: 0,
        },
    };
    let admission = block_new_preview.then(|| {
        app.shell.with_workspace_mut(|ws, _| {
            (0..7)
                .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
                .collect::<Vec<_>>()
        })
    });
    let requested = r12_key(&mut app, KeyCode::F(9));
    let retired = !app
        .transfer_pick
        .as_ref()
        .is_some_and(|pick| pick.owner == old_owner && pick.revision == old_revision);
    if !retired {
        drop(_proxy_sender);
        app.dismiss_transfer();
        release_tx.send(()).unwrap();
        r12_pump(&mut app, |app| {
            app.transfer_pick.is_none() && app.transfer_worker.is_none()
        });
        assert!(
            retired,
            "R12 Show target must retire the preceding Finish publisher before native return"
        );
        return;
    }
    if block_new_preview {
        assert!(matches!(requested, FeedOutcome::Failed { .. }));
        assert!(app.field_resolution.is_none());
        assert!(app.transfer_dialog.as_ref().unwrap().validation.is_none());
        drop(admission);
        r12_key(&mut app, KeyCode::F(9));
    }
    r12_key(&mut app, KeyCode::Enter);
    assert!(app
        .shell
        .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().is_empty()));
    r12_pump(&mut app, |app| ready(app, &target_b));
    let alias = app
        .transfer_dialog
        .as_ref()
        .unwrap()
        .preview_alias
        .as_ref()
        .unwrap();
    assert_eq!(alias.target, target_b);
    let displayed = alias.display.clone();
    assert!(r12_render(&mut app).contains(&displayed));
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    let busy = app.shell.with_workspace_mut(|ws, _| {
        ws.prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|e| e.kind)
    });
    drop(held);
    release_tx.send(()).unwrap();
    if let Some(receiver) = original_reply {
        let outcome = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        let error = app
            .shell
            .with_workspace_mut(|ws, _| ws.finish_pick(Some(outcome), |_| ()).unwrap_err());
        assert!(
            matches!(ApiError::from(error).kind, quickthorn_api::ApiErrorKind::DynamicTarget { error }
            if matches!(*error, quickthorn_api::DynamicTargetError::Cancelled))
        );
    }
    r12_pump(&mut app, |app| {
        app.shell.with_workspace_mut(|ws, _| {
            let mut admitted = Vec::new();
            for _ in 0..8 {
                match ws.prepare_pick_query(&query) {
                    Ok(Some(pick)) => admitted.push(pick),
                    _ => return false,
                }
            }
            true
        })
    });
    assert_eq!(busy, Some(quickthorn_api::ApiErrorKind::FavoriteBusy));
    assert!(ready(&mut app, &target_b));
    assert!(r12_render(&mut app).contains(&displayed));
    assert_eq!(workspace, app.workspace_snapshot().unwrap());
    assert_eq!(context, app.query_folder_context().unwrap());
    assert_eq!(
        chosen,
        app.shell
            .with_workspace(|ws, _, _| ws.capture_chosen_scope().unwrap())
    );
    assert_eq!(
        draft,
        serde_json::to_value(&app.transfer_dialog.as_ref().unwrap().draft).unwrap()
    );
    assert_eq!(bytes, std::fs::read(&store_path).unwrap());
    assert!(app
        .shell
        .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().is_empty()));
    assert!(temp.path().join("chosen.txt").exists());
    assert!(!a.join("chosen.txt").exists() && !b.join("chosen.txt").exists());
    r12_key(&mut app, KeyCode::Enter);
    r12_pump(&mut app, |app| {
        app.transfer_dialog.is_none()
            && b.join("chosen.txt").exists()
            && app.shell.with_workspace(|ws, _, _| {
                ws.engine()
                    .unwrap()
                    .jobs()
                    .iter()
                    .all(|job| job.state.is_terminal())
            })
    });
    assert_eq!(
        std::fs::read(b.join("chosen.txt")).unwrap(),
        b"R12 chosen payload"
    );
    assert!(!a.join("chosen.txt").exists());
    assert_eq!(
        temp.path().join("chosen.txt").exists(),
        operation == TransferOperation::Copy
    );
    assert_eq!(bytes, std::fs::read(&store_path).unwrap());
    app.shell.with_workspace(|ws, _, _| {
        let jobs = ws.engine().unwrap().jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].state, quickthorn_api::JobState::Completed);
    });
}

fn settle(app: &mut App) {
    for _ in quickthorn_testkit::tries() {
        app.poll_transfer();
        if app.transfer_worker.is_none() && app.transfer_dialog.as_ref().is_some_and(|d| !d.dirty) {
            return;
        }
        std::thread::yield_now();
    }
    panic!("transfer probe did not settle");
}
#[test]
fn alias_transfer_field_preserves_raw_preview_completion_and_real_copy() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("chosen"), b"tui alias payload").unwrap();
    let out = temp.path().join("archive");
    std::fs::create_dir(&out).unwrap();
    let stores = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(temp.path());
    app.shell.with_workspace_mut(|ws, _| {
        while !ws
            .column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
        let target = quickthorn_core::favorite_local_target(
            &quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(&out).unwrap()).unwrap(),
        );
        let mut row = quickthorn_api::FavoriteRecord::folder("archive", "TUI archive", target);
        row.alias = Some("archive".into());
        let store = quickthorn_core::FavoriteStore::at(stores.path().join("hotlist.toml"));
        store
            .mutate(None, quickthorn_api::FavoriteMutation::Add { record: row })
            .unwrap();
        ws.attach_hotlist_store(store).unwrap();
        ws.select_by_pattern("chosen").unwrap();
    });
    app.open_transfer(TransferOperation::Copy);
    settle(&mut app);
    app.handle_transfer_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    for c in "@ar".chars() {
        app.handle_transfer_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    settle(&mut app);
    app.handle_transfer_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    settle(&mut app);
    assert_eq!(
        app.transfer_dialog.as_ref().unwrap().destination,
        "@archive/"
    );
    let validation = app
        .transfer_dialog
        .as_ref()
        .unwrap()
        .validation
        .as_ref()
        .unwrap();
    assert_eq!(validation.alias.as_ref().unwrap().label, "TUI archive");
    assert_eq!(
        validation.interpretation,
        Some(TransferInterpretation::Directory)
    );
    app.handle_transfer_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    for _ in quickthorn_testkit::tries() {
        app.poll_transfer();
        if app.transfer_dialog.is_none() && out.join("chosen").exists() {
            break;
        }
        std::thread::yield_now();
    }
    assert!(
        app.transfer_dialog.is_none(),
        "{:?}",
        app.transfer_dialog
            .as_ref()
            .map(|d| (&d.error, &d.validation))
    );
    assert_eq!(
        std::fs::read(out.join("chosen")).unwrap(),
        b"tui alias payload"
    );
    app.shell
        .with_workspace(|ws, _, _| assert_eq!(ws.engine().unwrap().jobs().len(), 1));
}

#[test]
fn alias_transfer_stale_refusal_redisplays_new_target_before_second_enter() {
    let source = tempfile::tempdir().unwrap();
    let stores = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let changed = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("chosen"), b"second deliberate enter").unwrap();
    let mut app = crate::test_support::open_isolated_app(source.path());
    let row = |folder: &std::path::Path| {
        let target = quickthorn_core::favorite_local_target(
            &quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(folder).unwrap()).unwrap(),
        );
        let mut row = quickthorn_api::FavoriteRecord::folder("archive", "Current archive", target);
        row.alias = Some("archive".into());
        row
    };
    let store = quickthorn_core::FavoriteStore::at(stores.path().join("favorites.toml"));
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add {
                record: row(out.path()),
            },
        )
        .unwrap();
    app.shell.with_workspace_mut(|ws, _| {
        while !ws
            .column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
        ws.attach_hotlist_store(store.clone()).unwrap();
        ws.select_by_pattern("chosen").unwrap();
    });
    app.open_transfer(TransferOperation::Copy);
    settle(&mut app);
    app.handle_transfer_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    for c in "@archive".chars() {
        app.handle_transfer_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    settle(&mut app);
    let capture = app.transfer_dialog.as_ref().unwrap().draft.capture;
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Edit {
                record: row(changed.path()),
            },
        )
        .unwrap();
    app.shell
        .with_workspace_mut(|ws, _| ws.attach_hotlist_store(store).unwrap());
    app.handle_transfer_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    settle(&mut app);
    let dialog = app.transfer_dialog.as_ref().unwrap();
    assert_eq!(dialog.draft.capture, capture);
    assert_eq!(dialog.destination, "@archive");
    let changed_target = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(changed.path()).unwrap())
            .unwrap(),
    );
    assert_eq!(
        dialog
            .validation
            .as_ref()
            .and_then(|v| v.alias.as_ref())
            .map(|a| &a.target),
        Some(&changed_target)
    );
    assert!(dialog.error.is_some());
    app.shell
        .with_workspace(|ws, _, _| assert!(ws.engine().unwrap().jobs().is_empty()));
    assert!(!out.path().join("chosen").exists());
    assert!(!changed.path().join("chosen").exists());
    app.handle_transfer_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    for _ in quickthorn_testkit::tries() {
        app.poll_transfer();
        if app.transfer_dialog.is_none()
            && app.shell.with_workspace(|ws, _, _| {
                ws.engine()
                    .unwrap()
                    .jobs()
                    .iter()
                    .any(|job| job.state.is_terminal())
            })
        {
            break;
        }
        std::thread::yield_now();
    }
    assert!(app.transfer_dialog.is_none());
    assert_eq!(
        std::fs::read(changed.path().join("chosen")).unwrap(),
        b"second deliberate enter"
    );
    app.shell.with_workspace(|ws, _, _| {
        let jobs = ws.engine().unwrap().jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].state, quickthorn_api::JobState::Completed);
    });
}
