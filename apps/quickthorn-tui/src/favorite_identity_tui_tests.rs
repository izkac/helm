//! F7 task 7.1: real terminal consumers of recorded observations and relocation.
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{FavoriteHealthObservation, FavoriteHealthOutcome, FavoriteIdentityStatus};
use quickthorn_platform::folder_identity::{
    FakeFolderIdentity, FakeIdentityPlacement, FolderIdentity, IdentityPlatform,
};
use ratatui::{backend::TestBackend, Terminal};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

fn key(app: &mut App, code: KeyCode) -> FeedOutcome {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}
fn screen(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| frame.buffer[(x, y)].symbol())
                .collect::<String>()
                + "\n"
        })
        .collect()
}
#[track_caller]
fn until(mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < end, "terminal work did not settle");
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn flush(app: &App) {
    app.shell
        .with_workspace(|ws, _, _| ws.favorite_health_flush_handle().unwrap())
        .flush(Duration::from_secs(5))
        .unwrap();
}
fn local(path: &Path) -> quickthorn_api::FavoriteTarget {
    quickthorn_core::favorite_local_target(&quickthorn_vfs::VPath::from_os_path(path).unwrap())
}
fn fixture() -> (
    tempfile::TempDir,
    crate::test_support::IsolatedApp,
    FakeFolderIdentity,
    String,
) {
    let root = tempfile::tempdir().unwrap();
    for name in ["origin", "before", "after"] {
        std::fs::create_dir(root.path().join(name)).unwrap();
    }
    std::fs::write(root.path().join("after/witness.txt"), b"candidate").unwrap();
    let root_path = std::fs::canonicalize(root.path()).unwrap();
    let fake = FakeFolderIdentity::new();
    let identity = FolderIdentity::new(IdentityPlatform::Windows, &[7; 8], &[9; 16], None).unwrap();
    fake.set_volume(&root_path, &identity, true);
    for name in ["before", "after"] {
        fake.insert_folder(
            root_path.join(name),
            identity.clone(),
            FakeIdentityPlacement::Ordinary,
        );
    }
    let mut app = crate::test_support::open_isolated_app(&root.path().join("origin"));
    app.shell
        .with_workspace_mut(|ws, _| ws.set_folder_identity_port(Arc::new(fake.clone())));
    app.execute_command(
        "hotlist.add",
        serde_json::json!({"record": {
            "id":"", "name":"Moved", "target":local(&root_path.join("before")), "quick_key":1
        }}),
    )
    .unwrap();
    flush(&app);
    // One look is not enough: the writer may still hold its result.
    until(|| {
        app.shell
            .with_workspace_mut(|ws, _| ws.poll_favorite_health_cache());
        app.query_hotlist("").unwrap().entries[0].identity
            == Some(FavoriteIdentityStatus::Recorded {})
    });
    let id = app.query_hotlist("").unwrap().entries[0].id.clone();
    std::fs::remove_dir(root.path().join("before")).unwrap();
    fake.remove_folder(&root_path.join("before"));
    (root, app, fake, id)
}

#[test]
fn f7_recorded_health_is_text_in_real_picker_and_manager_renderers() {
    let (_root, mut app, _, _) = fixture();
    let mut window = app.query_hotlist("").unwrap();
    window.entries[0].health = Some(FavoriteHealthObservation {
        last_success: Some("2026-03-29".into()),
        last_failure: Some("2026-03-29".into()),
        last_failure_cause: Some(quickthorn_api::FavoriteFailureCause::AccessDenied),
        last_outcome: FavoriteHealthOutcome::Failure,
    });
    app.open_favorites_manager().unwrap();
    app.manager
        .as_mut()
        .unwrap()
        .apply_window(window.clone(), false);
    let rendered = screen(&mut app, 120, 36);
    assert!(
        rendered.contains("Access denied") && rendered.contains("2026-03-29"),
        "{rendered}"
    );
    assert!(rendered.contains("Identity recorded"), "{rendered}");
    app.open_favorites_picker().unwrap();
    app.handle_resize(120, 36);
    let args = app.favorites.as_ref().unwrap().search_args();
    let mut rows = app.query_folder_search(args).unwrap();
    rows.rows[0].health = window.entries[0].health.clone();
    app.favorites.as_mut().unwrap().apply_search(rows);
    let rendered = screen(&mut app, 120, 36);
    assert!(
        rendered.contains("Access denied") && rendered.contains("2026-03-29"),
        "{rendered}"
    );
    assert!(rendered.contains("Identity recorded"), "{rendered}");
}

#[test]
fn f7_idle_late_health_refresh_preserves_dirty_manager_revision_and_draft() {
    let (_root, mut app, fake, id) = fixture();
    app.open_favorites_manager().unwrap();
    let revision = app.manager.as_ref().unwrap().revision().to_string();
    app.manager.as_mut().unwrap().push_char('X');
    let draft = app.manager.as_ref().unwrap().selected_record().unwrap();
    app.shell.with_workspace_mut(|ws, _| {
        ws.begin_favorite_open(quickthorn_api::HotlistGoArgs {
            id: Some(id),
            intent: Some("f7-idle".into()),
            ..Default::default()
        })
        .unwrap();
    });
    until(|| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.folder_open_result("f7-idle").unwrap().status
                != quickthorn_api::FolderWorkStatus::Pending
        })
    });
    flush(&app);
    assert!(
        app.handle_events([]),
        "published equal-revision health must wake the open manager"
    );
    let rendered = screen(&mut app, 120, 36);
    assert!(rendered.contains("Folder not found"), "{rendered}");
    assert_eq!(app.manager.as_ref().unwrap().revision(), revision);
    assert_eq!(
        app.manager.as_ref().unwrap().selected_record().unwrap(),
        draft
    );
    assert!(app.manager.as_ref().unwrap().dirty());
    let calls = (fake.capture_count(), fake.resolve_count());
    for _ in 0..4 {
        assert!(!app.handle_events([]));
        screen(&mut app, 120, 36);
    }
    assert_eq!((fake.capture_count(), fake.resolve_count()), calls);
}

#[test]
fn f7_picker_updates_through_original_offer_and_lists_candidate() {
    let (root, mut app, fake, _) = fixture();
    app.open_favorites_picker().unwrap();
    key(&mut app, KeyCode::Enter);
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Update and open")
    });
    let before = app.query_hotlist("").unwrap();
    let offered = screen(&mut app, 120, 36);
    assert!(offered.contains("after"), "{offered}");
    key(&mut app, KeyCode::Char('u'));
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Folder opened.")
    });
    let after = app.query_hotlist("").unwrap();
    assert_ne!(before.revision, after.revision);
    assert_eq!(
        after.entries[0].target,
        local(&std::fs::canonicalize(root.path().join("after")).unwrap())
    );
    let snapshot = app.workspace_snapshot().unwrap();
    let pane = pane_snapshot(&snapshot, quickthorn_api::PaneSide::Left);
    // The folder is open before all of it is listed.
    until(|| {
        let listing = app.shell.with_workspace(|ws, r, k| {
            query_list_window(
                ws,
                r,
                k,
                pane.active_tab,
                &WindowRequest { offset: 0, len: 64 },
            )
            .unwrap()
        });
        listing.rows.iter().any(|row| row.name == "witness.txt")
    });
    assert!(
        fake.resolve_count() >= 2,
        "confirmation must freshly verify identity"
    );
}

fn offer(app: &mut App, id: &str, mode: quickthorn_api::FolderOpenMode) {
    app.route_resolved_command(
        "hotlist.go".into(),
        serde_json::json!({"id":id,"mode":mode}),
    );
    until(|| {
        app.handle_events([]);
        screen(app, 120, 36).contains("Update and open")
    });
}

#[test]
fn f7_each_lookup_outcome_has_its_own_message_and_never_offers_update() {
    use quickthorn_platform::folder_identity::{FakeIdentityStep, IdentityResolution as R};
    for (outcome, message) in [
        (R::InTrash, "Folder is in Trash"),
        (
            R::NotFound {
                limited_coverage: false,
            },
            "Folder not found. Edit",
        ),
        (
            R::NotFound {
                limited_coverage: true,
            },
            "limited search area",
        ),
        (R::Ambiguous, "More than one folder matched"),
        (R::VolumeUnavailable, "Recorded volume is unavailable"),
        (R::VolumeMismatch, "A different volume is mounted"),
        (R::TimedOut, "Folder lookup timed out"),
    ] {
        let (root, mut app, fake, id) = fixture();
        fake.script_resolve(
            std::fs::canonicalize(root.path()).unwrap().join("before"),
            FakeIdentityStep::immediate(Ok(outcome)),
        );
        let before = app.query_hotlist("").unwrap();
        let panes = app.workspace_snapshot().unwrap();
        app.route_resolved_command("hotlist.go".into(), serde_json::json!({"id":id}));
        until(|| {
            app.handle_events([]);
            screen(&mut app, 120, 36).contains(message)
        });
        let rendered = screen(&mut app, 120, 36);
        assert!(
            !rendered.contains("Update and open") && !rendered.contains("o Open once"),
            "{rendered}"
        );
        key(&mut app, KeyCode::Char('u'));
        assert_eq!(app.query_hotlist("").unwrap().revision, before.revision);
        assert_eq!(app.workspace_snapshot().unwrap(), panes);
        key(&mut app, KeyCode::Esc);
        assert!(app.relocation.is_none());
    }
}

#[test]
fn f7_confirm_terminal_outcomes_retire_update_authority() {
    use quickthorn_api::{HotlistRelocateResult as R, RelocationStaleReason as S};
    for (answer, message, once) in [
        (
            R::StaleOffer {
                reason: S::UnknownToken,
            },
            "no longer available",
            false,
        ),
        (R::StaleOffer { reason: S::Expired }, "Offer expired", false),
        (
            R::StaleOffer {
                reason: S::TargetChanged,
            },
            "Favorite target changed",
            false,
        ),
        (
            R::StaleOffer {
                reason: S::CandidateChanged,
            },
            "Candidate moved",
            false,
        ),
        (
            R::StaleOffer {
                reason: S::Superseded,
            },
            "newer folder request",
            false,
        ),
        (
            R::StaleOffer {
                reason: S::ContextChanged,
            },
            "Original pane or tab changed",
            false,
        ),
        (
            R::RevisionConflict {
                error: api_internal("external edit".into()),
                open_once_available: true,
                expires_at: "2099-01-01T00:00:00Z".into(),
            },
            "Favorites changed",
            true,
        ),
        (
            R::RevisionConflict {
                error: api_internal("external edit".into()),
                open_once_available: false,
                expires_at: "2099-01-01T00:00:00Z".into(),
            },
            "Favorites changed",
            false,
        ),
        (
            R::VerificationFailed {
                error: api_internal("permission refused".into()),
            },
            "Candidate verification failed",
            false,
        ),
    ] {
        let (_root, mut app, _, id) = fixture();
        offer(&mut app, &id, quickthorn_api::FolderOpenMode::Current);
        app.apply_relocation_answer(answer);
        let rendered = screen(&mut app, 120, 36);
        assert!(rendered.contains(message), "{rendered}");
        assert!(
            !rendered.contains("Update and open"),
            "terminal response must retire Update: {rendered}"
        );
        assert_eq!(rendered.contains("o Open once"), once, "{rendered}");
    }
}

#[test]
fn f7_open_once_preserves_metadata_and_captured_other_new_tab_after_focus_switch() {
    let (root, mut app, _, id) = fixture();
    let before = app.query_hotlist("").unwrap();
    let tabs = app.workspace_snapshot().unwrap();
    offer(&mut app, &id, quickthorn_api::FolderOpenMode::OtherNewTab);
    app.execute_command("panel.switch", serde_json::Value::Null)
        .unwrap();
    key(&mut app, KeyCode::Char('o'));
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Opened once; favorite unchanged")
    });
    let snapshot = app.workspace_snapshot().unwrap();
    let left = pane_snapshot(&snapshot, quickthorn_api::PaneSide::Left);
    let right = pane_snapshot(&snapshot, quickthorn_api::PaneSide::Right);
    assert_eq!(left, pane_snapshot(&tabs, quickthorn_api::PaneSide::Left));
    assert_eq!(
        right.tabs.len(),
        pane_snapshot(&tabs, quickthorn_api::PaneSide::Right)
            .tabs
            .len()
            + 1
    );
    let tab = right
        .tabs
        .iter()
        .find(|tab| tab.tab == right.active_tab)
        .unwrap();
    assert_eq!(
        tab.path.as_ref().unwrap().as_str(),
        quickthorn_vfs::VPath::from_os_path(
            &std::fs::canonicalize(root.path().join("after")).unwrap()
        )
        .unwrap()
        .to_string()
    );
    assert_eq!(app.query_hotlist("").unwrap().revision, before.revision);
    assert!(!screen(&mut app, 120, 36).contains("Saved"));
}

struct CountProvider {
    inner: Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
    base: quickthorn_vfs::VPath,
    calls: std::sync::atomic::AtomicUsize,
    gate: Option<Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    gate_path: quickthorn_vfs::VPath,
}
impl CountProvider {
    fn path(&self, relative: &quickthorn_vfs::VPath) -> quickthorn_vfs::VPath {
        let mut path = self.base.clone();
        for part in relative.segments() {
            path.push(part.clone());
        }
        path
    }
}
impl quickthorn_vfs::VfsProvider for CountProvider {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn kind(&self) -> quickthorn_vfs::ProviderKind {
        quickthorn_vfs::ProviderKind::Local
    }
    fn list(
        &self,
        p: &quickthorn_vfs::VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.list(&self.path(p), o)
    }
    fn metadata(
        &self,
        p: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(gate) = self.gate.as_ref().filter(|_| p == &self.gate_path) {
            let mut released = gate.0.lock().unwrap();
            while !*released {
                released = gate.1.wait(released).unwrap();
            }
        }
        self.inner.metadata(&self.path(p))
    }
    fn metadata_no_follow(
        &self,
        p: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.metadata_no_follow(&self.path(p))
    }
    fn read(
        &self,
        p: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.read(&self.path(p))
    }
    fn watch(
        &self,
        p: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WatchStream> {
        self.inner.watch(&self.path(p))
    }
    fn to_os_path(&self, p: &quickthorn_vfs::VPath) -> quickthorn_vfs::Result<std::path::PathBuf> {
        self.inner.to_os_path(&self.path(p))
    }
    fn project_os_path(
        &self,
        p: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<std::path::PathBuf> {
        self.inner.project_os_path(&self.path(p))
    }
    fn native_path_to_relative(&self, p: &Path) -> quickthorn_vfs::Result<quickthorn_vfs::VPath> {
        self.inner.native_path_to_relative(p)
    }
}
struct Release(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
impl Release {
    fn release(&self) {
        *self.0 .0.lock().unwrap() = true;
        self.0 .1.notify_all();
    }
}
impl Drop for Release {
    fn drop(&mut self) {
        self.release();
    }
}
fn count_provider(app: &App, path: &Path, held: bool) -> (Arc<CountProvider>, Release) {
    let logical =
        quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(path).unwrap()).unwrap();
    let (inner, relative) = app
        .shell
        .with_workspace(|ws, _, _| ws.mounted_provider().resolve(&logical).unwrap());
    let mount = quickthorn_vfs::VPath::from_segments(
        logical.segments()[..logical.segments().len() - relative.segments().len()].to_vec(),
    );
    let gate = Release(Arc::new((
        std::sync::Mutex::new(false),
        std::sync::Condvar::new(),
    )));
    let provider = Arc::new(CountProvider {
        inner,
        base: quickthorn_vfs::VPath::root(),
        calls: Default::default(),
        gate: held.then(|| gate.0.clone()),
        gate_path: relative,
    });
    app.shell
        .with_workspace_mut(|ws, _| ws.mounted_provider().mount(mount, provider.clone()));
    (provider, gate)
}

#[test]
fn f7_saved_receipt_survives_real_pending_then_failed_nested_open_and_undo_restores_target() {
    let (root, mut app, _, id) = fixture();
    let before = app.query_hotlist("").unwrap();
    let (provider, gate) = count_provider(&app, &root.path().join("after"), true);
    app.route_resolved_command(
        "hotlist.go".into(),
        serde_json::json!({"id":id,"intent":"f7-original-miss"}),
    );
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        app.handle_events([]);
        let text = screen(&mut app, 120, 36);
        if text.contains("Update and open") {
            break;
        }
        assert!(Instant::now() < end, "{text}");
    }
    key(&mut app, KeyCode::Char('u'));
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Saved")
    });
    assert!(provider.calls.load(std::sync::atomic::Ordering::SeqCst) > 0);
    let pending = screen(&mut app, 120, 36);
    assert!(
        pending.contains("Saved") && pending.contains("Ctrl+Z Undo"),
        "{pending}"
    );
    assert!(
        pending.contains("Opening folder") && !pending.contains("Folder opened."),
        "{pending}"
    );
    let nested = app.folder_open.as_ref().unwrap().intent.clone();
    assert_ne!(
        nested, "f7-original-miss",
        "poll the new nested intent, not the retained missing result"
    );
    assert_ne!(app.query_hotlist("").unwrap().revision, before.revision);
    std::fs::remove_file(root.path().join("after/witness.txt")).unwrap();
    std::fs::remove_dir(root.path().join("after")).unwrap();
    gate.release();
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Folder did not open")
    });
    let failed = screen(&mut app, 120, 36);
    assert!(
        failed.contains("Saved") && failed.contains("Ctrl+Z Undo"),
        "{failed}"
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Undone")
    });
    let undone = screen(&mut app, 120, 36);
    assert!(undone.contains("Undone"), "{undone}");
    assert_eq!(
        app.query_hotlist("").unwrap().entries[0].target,
        before.entries[0].target
    );
}

#[test]
fn f7_presentation_uses_zero_provider_identity_and_sidecar_io() {
    let (root, mut app, fake, _) = fixture();
    let (provider, _release) = count_provider(&app, &root.path().join("origin"), false);
    flush(&app);
    app.shell
        .with_workspace_mut(|ws, _| ws.poll_favorite_health_cache());
    let counts = app
        .shell
        .with_workspace(|ws, _, _| ws.favorite_state_store().unwrap().io_counts());
    let before = (
        provider.calls.load(std::sync::atomic::Ordering::SeqCst),
        fake.capture_count(),
        fake.resolve_count(),
        counts.reads(),
        counts.write_attempts(),
        counts.publications(),
        counts.bytes_read(),
    );
    app.open_favorites_picker().unwrap();
    app.handle_resize(120, 36);
    for _ in 0..3 {
        screen(&mut app, 120, 36);
        key(&mut app, KeyCode::F(2));
        key(&mut app, KeyCode::Char('M'));
        key(&mut app, KeyCode::Backspace);
        app.handle_events([]);
    }
    app.open_favorites_manager().unwrap();
    for _ in 0..3 {
        screen(&mut app, 80, 24);
        app.handle_events([]);
    }
    assert_eq!(
        (
            provider.calls.load(std::sync::atomic::Ordering::SeqCst),
            fake.capture_count(),
            fake.resolve_count(),
            counts.reads(),
            counts.write_attempts(),
            counts.publications(),
            counts.bytes_read()
        ),
        before,
        "presentation must consume loaded observations without I/O"
    );
}

#[test]
fn f7_expired_conflict_never_revives_open_once() {
    let (_root, mut app, _, id) = fixture();
    offer(&mut app, &id, quickthorn_api::FolderOpenMode::Current);
    app.apply_relocation_answer(quickthorn_api::HotlistRelocateResult::RevisionConflict {
        error: api_internal("external edit".into()),
        open_once_available: true,
        expires_at: "2000-01-01T00:00:00Z".into(),
    });
    app.handle_events([]);
    let rendered = screen(&mut app, 120, 36);
    assert!(
        !rendered.contains("o Open once") && !rendered.contains("Update and open"),
        "{rendered}"
    );
    assert!(rendered.contains("expired"), "{rendered}");
}

#[test]
fn f7_all_entry_routes_decline_without_losing_original_picker_query() {
    for route in ["picker", "menu", "digit", "assigned", "legacy"] {
        let (_root, mut app, _, id) = fixture();
        let before = app.query_hotlist("").unwrap();
        match route {
            "picker" => {
                app.open_favorites_picker().unwrap();
                for ch in "Moved".chars() {
                    key(&mut app, KeyCode::Char(ch));
                }
                key(&mut app, KeyCode::Enter);
            }
            "menu" | "digit" => {
                app.open_quick_menu(serde_json::Value::Null).unwrap();
                key(
                    &mut app,
                    if route == "menu" {
                        KeyCode::Enter
                    } else {
                        KeyCode::Char('1')
                    },
                );
            }
            "assigned" => {
                app.shell
                    .dispatch_command(Command::RebindKey {
                        chord: "Alt+H".into(),
                        command: "hotlist.go".into(),
                        args: Some(serde_json::json!({"id":id})),
                    })
                    .unwrap();
                app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::ALT));
            }
            _ => {
                app.route_resolved_command(
                    "hotlist.go".into(),
                    serde_json::json!({"name":"Moved"}),
                );
            }
        }
        until(|| {
            app.handle_events([]);
            screen(&mut app, 120, 36).contains("Update and open")
        });
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.query_hotlist("").unwrap().revision, before.revision);
        assert!(app.relocation.is_none());
        if route == "picker" {
            assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "Moved");
            assert_eq!(
                app.favorites.as_ref().unwrap().selected_entry_id(),
                Some(id.as_str())
            );
        }
    }
}

#[test]
fn f7_late_old_open_cannot_replace_a_new_prompt() {
    let (_root, mut app, _, id) = fixture();
    offer(&mut app, &id, quickthorn_api::FolderOpenMode::Current);
    let old = app.folder_intent;
    offer(&mut app, &id, quickthorn_api::FolderOpenMode::Other);
    let before = screen(&mut app, 120, 36);
    app.finish_relocation_open(
        old,
        quickthorn_api::FolderOpenResult {
            relocation: None,
            resolution: None,
            intent: "old-nested".into(),
            status: quickthorn_api::FolderWorkStatus::Opened,
            tab: None,
            error: None,
            connection_attempt: None,
            offer_forget: false,
        },
    );
    assert_eq!(screen(&mut app, 120, 36), before);
}

#[test]
fn f7_undo_conflict_survives_later_real_nested_open_failure() {
    let (root, mut app, _, id) = fixture();
    let (_provider, gate) = count_provider(&app, &root.path().join("after"), true);
    offer(&mut app, &id, quickthorn_api::FolderOpenMode::Current);
    key(&mut app, KeyCode::Char('u'));
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Saved")
    });
    let current = app.query_hotlist("").unwrap();
    let record = quickthorn_api::FavoriteRecord::folder(
        &id,
        "External name edit",
        current.entries[0].target.clone(),
    );
    app.shell
        .dispatch_command(Command::Execute {
            binding_chord: None,
            id: "hotlist.edit".into(),
            args: serde_json::json!(quickthorn_api::FavoriteMutationArgs {
                native_variables: quickthorn_api::NativeVariablePolicy::Convert,
                expected_revision: current.revision,
                mutation: quickthorn_api::FavoriteMutation::Edit { record },
            }),
        })
        .unwrap();
    app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert!(screen(&mut app, 120, 36).contains("Undo failed"));
    std::fs::remove_file(root.path().join("after/witness.txt")).unwrap();
    std::fs::remove_dir(root.path().join("after")).unwrap();
    gate.release();
    until(|| {
        app.folder_open.is_none() || {
            app.handle_events([]);
            false
        }
    });
    let rendered = screen(&mut app, 120, 36);
    assert!(
        rendered.contains("Saved")
            && rendered.contains("Undo failed")
            && rendered.contains("Ctrl+Z Undo"),
        "{rendered}"
    );
}

#[test]
fn f7_recorded_projection_covers_silence_same_day_precedence_and_all_identity_reasons() {
    use quickthorn_api::{FavoriteFailureCause as C, FavoriteIdentityUnsupportedReason as R};
    let (_root, mut app, _, _) = fixture();
    app.open_favorites_manager().unwrap();
    let mut window = app.query_hotlist("").unwrap();
    window.entries[0].health = None;
    window.entries[0].identity = None;
    app.manager
        .as_mut()
        .unwrap()
        .apply_window(window.clone(), false);
    let empty = screen(&mut app, 120, 36);
    assert!(
        !empty.contains("Opened ")
            && !empty.contains("Couldn't open")
            && !empty.contains("Identity ")
    );
    for (reason, text) in [
        (R::FileSystem, "file system"),
        (R::NetworkVolume, "network volume"),
        (R::NoVolumeKey, "no stable volume key"),
        (R::NoReuseGuard, "no replacement guard"),
        (R::NotAFolder, "not a folder"),
        (R::AccessDenied, "access denied"),
        (R::NonLocalRoute, "non-local route"),
        (R::ForeignPlatform, "another operating system"),
    ] {
        window.entries[0].identity = Some(FavoriteIdentityStatus::Unsupported { reason });
        app.manager
            .as_mut()
            .unwrap()
            .apply_window(window.clone(), false);
        assert!(screen(&mut app, 120, 36).contains(text));
    }
    for cause in [
        C::NotFound,
        C::NotAFolder,
        C::AccessDenied,
        C::VolumeUnavailable,
        C::IoError,
        C::UnsupportedTarget,
        C::ConnectionMissing,
        C::Unreachable,
        C::AuthenticationFailed,
        C::HostKeyRejected,
    ] {
        window.entries[0].health = Some(FavoriteHealthObservation {
            last_success: Some("0099-12-31".into()),
            last_failure: Some("0099-12-31".into()),
            last_failure_cause: Some(cause),
            last_outcome: FavoriteHealthOutcome::Failure,
        });
        app.manager
            .as_mut()
            .unwrap()
            .apply_window(window.clone(), false);
        let rendered = screen(&mut app, 120, 36);
        assert!(
            rendered.contains("Couldn't open")
                && rendered.contains("0099-12-31")
                && !rendered.contains("Opened 0099"),
            "{rendered}"
        );
        window.entries[0].health.as_mut().unwrap().last_outcome = FavoriteHealthOutcome::Success;
        app.manager
            .as_mut()
            .unwrap()
            .apply_window(window.clone(), false);
        let rendered = screen(&mut app, 120, 36);
        assert!(
            rendered.contains("Opened 0099-12-31") && !rendered.contains("Couldn't open"),
            "{rendered}"
        );
    }
}

#[test]
fn f7_busy_lookup_is_typed_without_an_update_action() {
    use quickthorn_platform::folder_identity::{
        FakeIdentityStep, IdentityGate, IdentityResolution,
    };
    struct OpenGate(IdentityGate);
    impl Drop for OpenGate {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let (root, mut app, fake, id) = fixture();
    let gate = OpenGate(IdentityGate::new());
    let native = std::fs::canonicalize(root.path()).unwrap();
    fake.script_resolve(
        native.join("before"),
        FakeIdentityStep::gated(
            Ok(IdentityResolution::Found {
                path: native.join("after"),
            }),
            gate.0.clone(),
            false,
        ),
    );
    app.shell.with_workspace_mut(|ws, _| {
        ws.begin_favorite_open(quickthorn_api::HotlistGoArgs {
            id: Some(id.clone()),
            intent: Some("f7-occupied-physical-slot".into()),
            ..Default::default()
        })
        .unwrap()
    });
    until(|| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.folder_open_result("f7-occupied-physical-slot").unwrap();
        });
        fake.resolve_count() > 0
    });
    gate.0.wait_until_entered();
    app.route_resolved_command("hotlist.go".into(), serde_json::json!({"id":id}));
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Folder lookup is busy")
    });
    let rendered = screen(&mut app, 120, 36);
    assert!(
        !rendered.contains("Update and open") && !rendered.contains("o Open once"),
        "{rendered}"
    );
    gate.0.release();
}

#[test]
fn f7_confirmation_returns_pending_and_keeps_terminal_responsive_while_verification_is_held() {
    use quickthorn_platform::folder_identity::{
        FakeIdentityStep, IdentityGate, IdentityResolution,
    };
    struct OpenGate(IdentityGate);
    impl Drop for OpenGate {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let (root, mut app, fake, id) = fixture();
    offer(&mut app, &id, quickthorn_api::FolderOpenMode::Current);
    let native = std::fs::canonicalize(root.path()).unwrap().join("after");
    let gate = OpenGate(IdentityGate::new());
    fake.script_resolve(
        &native,
        FakeIdentityStep::gated(
            Ok(IdentityResolution::Found {
                path: native.clone(),
            }),
            gate.0.clone(),
            false,
        ),
    );
    let (send, receive) = std::sync::mpsc::channel();
    let ui = std::thread::spawn(move || {
        let answer = key(&mut app, KeyCode::Char('u'));
        send.send((app, answer)).map_err(|_| ()).unwrap();
    });
    gate.0.wait_until_entered();
    let returned = receive.recv_timeout(Duration::from_secs(4));
    if returned.is_err() {
        gate.0.release();
    }
    let (mut app, answer) =
        returned.expect("the UI must return while native verification remains held");
    ui.join().unwrap();
    assert_eq!(
        answer,
        FeedOutcome::Pending,
        "confirmation submission is not a terminal result"
    );
    let verifying = screen(&mut app, 60, 20);
    assert!(
        verifying.contains("Verifying") && !verifying.contains("Saved"),
        "{verifying}"
    );
    app.handle_events([]);
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Char('o'));
    assert!(
        app.relocation.is_some(),
        "submitted verification consumes Cancel and duplicate confirmation"
    );
    assert!(screen(&mut app, 60, 20).contains("Verifying"));
    gate.0.release();
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Folder opened.")
    });
    assert!(screen(&mut app, 120, 36).contains("Saved"));
}

#[test]
fn f7_confirmation_late_owner_cannot_replace_a_new_busy_prompt() {
    use quickthorn_platform::folder_identity::{
        FakeIdentityStep, IdentityGate, IdentityResolution,
    };
    struct OpenGate(IdentityGate);
    impl Drop for OpenGate {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let (root, mut app, fake, id) = fixture();
    offer(&mut app, &id, quickthorn_api::FolderOpenMode::Current);
    let native = std::fs::canonicalize(root.path()).unwrap().join("after");
    let gate = OpenGate(IdentityGate::new());
    fake.script_resolve(
        &native,
        FakeIdentityStep::gated(
            Ok(IdentityResolution::Found {
                path: native.clone(),
            }),
            gate.0.clone(),
            false,
        ),
    );
    assert_eq!(key(&mut app, KeyCode::Char('u')), FeedOutcome::Pending);
    gate.0.wait_until_entered();
    app.route_resolved_command(
        "hotlist.go".into(),
        serde_json::json!({"id":id,"mode":"other"}),
    );
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Folder lookup is busy")
    });
    gate.0.release();
    until(|| {
        app.handle_events([]);
        app.relocation_command.is_none()
    });
    let rendered = screen(&mut app, 120, 36);
    assert!(
        rendered.contains("Folder lookup is busy") && !rendered.contains("Saved"),
        "{rendered}"
    );
    assert_eq!(
        app.query_hotlist("").unwrap().entries[0].target,
        local(&std::fs::canonicalize(root.path()).unwrap().join("before"))
    );
}

#[test]
fn f7_undo_returns_pending_and_renders_while_the_real_store_lock_is_held() {
    let (_root, mut app, _, id) = fixture();
    let original = app.query_hotlist("").unwrap().entries[0].target.clone();
    offer(&mut app, &id, quickthorn_api::FolderOpenMode::Current);
    key(&mut app, KeyCode::Char('u'));
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Folder opened.")
    });
    flush(&app);
    let lock_path = app.shell.with_workspace(|ws, _, _| {
        ws.hotlist_store()
            .unwrap()
            .path()
            .with_extension("toml.lock")
    });
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .unwrap();
    lock.lock().unwrap();
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL)),
        FeedOutcome::Pending,
        "Undo must submit without waiting for the held store"
    );
    app.handle_events([]);
    let waiting = screen(&mut app, 60, 20);
    assert!(
        waiting.contains("Undoing saved target")
            && waiting.contains("Saved")
            && !waiting.contains("Undone"),
        "{waiting}"
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    key(&mut app, KeyCode::Esc);
    assert!(
        app.relocation.is_some(),
        "Undo submission consumes duplicate/Cancel until its real receipt"
    );
    lock.unlock().unwrap();
    until(|| {
        app.handle_events([]);
        screen(&mut app, 120, 36).contains("Undone")
    });
    assert_eq!(app.query_hotlist("").unwrap().entries[0].target, original);
}

#[test]
fn f7_dirty_pair_observations_do_not_attach_health_from_a_changed_right_target() {
    let (root, mut app, _, _) = fixture();
    let native = std::fs::canonicalize(root.path()).unwrap();
    let expected_revision = app.query_hotlist("").unwrap().revision;
    app.execute_command("hotlist.add",serde_json::json!({"expected_revision":expected_revision,"record":{"id":"","name":"Pair","kind":"pair","left":local(&native.join("before")),"right":local(&native.join("after"))}})).unwrap();
    app.open_favorites_manager().unwrap();
    app.manager.as_mut().unwrap().move_selection(1);
    app.manager.as_mut().unwrap().push_char('X');
    let revision = app.manager.as_ref().unwrap().revision().to_string();
    let draft = app.manager.as_ref().unwrap().selected_record().unwrap();
    let mut changed = app.query_hotlist("").unwrap();
    let pair = changed
        .entries
        .iter_mut()
        .find(|entry| entry.name == "Pair")
        .unwrap();
    pair.pair.as_mut().unwrap().right.target = local(&native.join("external-right"));
    pair.health = Some(FavoriteHealthObservation {
        last_success: None,
        last_failure: Some("2026-11-14".into()),
        last_failure_cause: Some(quickthorn_api::FavoriteFailureCause::AccessDenied),
        last_outcome: FavoriteHealthOutcome::Failure,
    });
    app.manager.as_mut().unwrap().apply_observations(changed);
    assert!(
        !screen(&mut app, 120, 36).contains("Access denied"),
        "a changed pair is a different health target"
    );
    assert_eq!(app.manager.as_ref().unwrap().revision(), revision);
    assert_eq!(
        app.manager.as_ref().unwrap().selected_record().unwrap(),
        draft
    );
}

#[test]
fn f7_picker_lookup_returns_pending_and_query_change_retires_held_lookup() {
    use quickthorn_platform::folder_identity::{
        FakeIdentityStep, IdentityGate, IdentityResolution,
    };
    struct OpenGate(IdentityGate);
    impl Drop for OpenGate {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let (root, mut app, fake, _) = fixture();
    app.open_favorites_picker().unwrap();
    for ch in "Moved".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    let context = app.favorites.as_ref().unwrap().context().clone();
    let panes = app.workspace_snapshot().unwrap();
    let native = std::fs::canonicalize(root.path()).unwrap();
    let gate = OpenGate(IdentityGate::new());
    fake.script_resolve(
        native.join("before"),
        FakeIdentityStep::gated(
            Ok(IdentityResolution::Found {
                path: native.join("after"),
            }),
            gate.0.clone(),
            false,
        ),
    );
    assert_eq!(
        key(&mut app, KeyCode::Enter),
        FeedOutcome::Pending,
        "the picker must return before its native lookup finishes"
    );
    until(|| {
        app.handle_events([]);
        fake.resolve_count() > 0
    });
    gate.0.wait_until_entered();
    let intent = app.folder_open.as_ref().unwrap().intent.clone();
    assert!(screen(&mut app, 120, 36).contains("Opening folder"));
    assert_eq!(
        key(&mut app, KeyCode::Enter),
        FeedOutcome::Pending,
        "duplicate Enter preserves the original owner"
    );
    assert_eq!(app.folder_open.as_ref().unwrap().intent, intent);
    key(&mut app, KeyCode::Char('X'));
    assert!(app.folder_open.is_none());
    assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "MovedX");
    assert_eq!(app.favorites.as_ref().unwrap().context(), &context);
    gate.0.release();
    until(|| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.folder_open_result(&intent).unwrap().status
                == quickthorn_api::FolderWorkStatus::Cancelled
        })
    });
    app.handle_events([]);
    assert!(app.relocation.is_none());
    assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "MovedX");
    assert_eq!(app.workspace_snapshot().unwrap(), panes);
}

#[test]
fn f7_dirty_filtered_manager_observes_selected_id_after_an_external_name_edit() {
    let (_root, mut app, _, id) = fixture();
    app.open_favorites_manager().unwrap();
    app.manager.as_mut().unwrap().push_char('X');
    app.manager.as_mut().unwrap().begin_filter();
    for ch in "Moved".chars() {
        app.manager.as_mut().unwrap().push_char(ch);
    }
    app.reload_manager(true).unwrap();
    assert!(app.manager.as_ref().unwrap().dirty());
    let draft = app.manager.as_ref().unwrap().selected_record().unwrap();
    let revision = app.manager.as_ref().unwrap().revision().to_string();
    let entry = app.query_hotlist("").unwrap().entries[0].clone();
    app.shell
        .dispatch_command(Command::Execute {
            binding_chord: None,
            id: "hotlist.edit".into(),
            args: serde_json::json!(quickthorn_api::FavoriteMutationArgs {
                native_variables: quickthorn_api::NativeVariablePolicy::Convert,
                expected_revision: revision.clone(),
                mutation: quickthorn_api::FavoriteMutation::Edit {
                    record: quickthorn_api::FavoriteRecord::folder(&id, "External", entry.target)
                },
            }),
        })
        .unwrap();
    assert!(
        app.query_hotlist("Moved").unwrap().entries.is_empty(),
        "the newer metadata must exclude the selected ID from this query"
    );
    app.shell.with_workspace_mut(|ws, _| {
        ws.begin_favorite_open(quickthorn_api::HotlistGoArgs {
            id: Some(id),
            intent: Some("f7-off-page-health".into()),
            ..Default::default()
        })
        .unwrap()
    });
    until(|| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.folder_open_result("f7-off-page-health").unwrap().status
                != quickthorn_api::FolderWorkStatus::Pending
        })
    });
    flush(&app);
    app.handle_events([]);
    let rendered = screen(&mut app, 120, 36);
    assert!(rendered.contains("Folder not found"),"selected dirty details must follow published health even outside the new filter: {rendered}");
    assert_eq!(
        app.manager.as_ref().unwrap().selected_record().unwrap(),
        draft
    );
    assert_eq!(app.manager.as_ref().unwrap().revision(), revision);
    assert!(app.manager.as_ref().unwrap().dirty());
}
