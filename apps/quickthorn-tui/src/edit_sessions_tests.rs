use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{EditSessionSnapshot, EditSessionState, PaneSide, Query, QueryResult};
use quickthorn_core::{EventSubscription, Settings, SettingsStore, Workspace};
use quickthorn_platform::{edit_temp::create_private_session_file, editor::FakeEditor};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    pack_and_publish, ArchiveKind, MountTable, PackInput, VPath, VfsProvider, WriteOptions,
    ZipArchiveProvider,
};
use ratatui::{backend::TestBackend, Terminal};
use serde_json::json;

use crate::test_support::{open_isolated_app, open_isolated_app_with_suggestions_at, IsolatedApp};
use crate::{App, FeedOutcome, UiMode};

struct Fixture {
    app: IsolatedApp,
    events: EventSubscription,
    remote: Arc<FakeVfs>,
    _root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let browse = root.path().join("browse");
        std::fs::create_dir(&browse).unwrap();
        let app = open_isolated_app(&browse);
        let remote = Arc::new(
            FakeVfs::builder()
                .file_with_content("/notes.txt", b"original")
                .file_with_content("/other.txt", b"other")
                .build(),
        );
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), remote.clone());
        let store = SettingsStore::at(root.path().join("settings.toml"));
        let mut settings = Settings::default();
        settings.tools.editor = "fixture-editor".into();
        store.save(&settings).unwrap();
        let mut workspace =
            Workspace::new_with_settings(mounts, VPath::root(), VPath::root(), Some(store))
                .unwrap();
        workspace.set_editor_launcher(Arc::new(FakeEditor::new()));
        workspace.attach_engine(Arc::new(quickthorn_ops::Engine::new(
            Arc::new(workspace.mounted_provider()),
            workspace.job_event_sink(),
        )));
        app.shell().with_workspace_mut(|ws, _| *ws = workspace);
        let events = app.shell().subscribe();
        Self {
            app,
            events,
            remote,
            _root: root,
        }
    }

    fn edit(&mut self, source: &str) -> PathBuf {
        self.app
            .execute_command("file.edit", json!({"path": source}))
            .unwrap();
        self.tick();
        snapshots(&self.app)
            .into_iter()
            .find(|row| row.source_path.as_deref() == Some(source))
            .unwrap()
            .temp_path
            .into()
    }

    fn tick(&mut self) {
        self.app.handle_events(
            self.events
                .drain()
                .into_iter()
                .filter_map(quickthorn_core::to_api_event),
        );
    }

    fn wait_for_text(&mut self, expected: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.tick();
            let frame = render(&mut self.app, 96, 24);
            if frame.contains(expected) {
                return frame;
            }
            assert!(
                Instant::now() < deadline,
                "Expected {expected:?}; frame:\n{frame}"
            );
            if let Some(event) = self
                .events
                .recv_timeout(Duration::from_millis(100))
                .ok()
                .and_then(quickthorn_core::to_api_event)
            {
                self.app.handle_event(event);
            }
        }
    }
}

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

fn read(provider: &dyn VfsProvider, source: &str) -> Vec<u8> {
    provider.read(&path(source)).unwrap().read_to_end().unwrap()
}

fn snapshots(app: &App) -> Vec<EditSessionSnapshot> {
    app.shell().with_workspace(|ws, reg, km| {
        let QueryResult::EditSessions(rows) =
            quickthorn_core::handle_query(Some(ws), reg, km, Query::EditSessions).unwrap()
        else {
            panic!("expected edit sessions");
        };
        rows
    })
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    app.render(&mut terminal).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .chunks(width as usize)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn key(app: &mut App, code: KeyCode) -> FeedOutcome {
    app.handle_key(KeyEvent::from(code))
}

fn open_prompt(app: &mut App) {
    app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::ALT));
}

#[test]
fn f4_opens_nonlocal_edit_and_no_idle_indicator_is_rendered() {
    let mut fx = Fixture::new();
    assert!(!render(&mut fx.app, 96, 24).contains("[Edit:"));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fx.app.shell().with_workspace(|ws, _, _| {
        ws.column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
    }) {
        assert!(Instant::now() < deadline, "fixture listing did not finish");
        std::thread::yield_now();
    }
    key(&mut fx.app, KeyCode::Home);
    assert_eq!(
        key(&mut fx.app, KeyCode::F(4)),
        FeedOutcome::Executed {
            id: "file.edit".into()
        }
    );
    assert_eq!(snapshots(&fx.app)[0].state, EditSessionState::Clean);
    fx.wait_for_text("[Edit: 1 clean]");
    assert!(!render(&mut fx.app, 24, 8).contains("[Edit: 1 clean"));
}

#[test]
fn save_prompts_for_sync_and_writes_real_source_bytes() {
    let mut fx = Fixture::new();
    let temp = fx.edit("/notes.txt");
    for (sync_key, bytes) in [
        (KeyCode::Char('s'), "first"),
        (KeyCode::Enter, "second"),
        (KeyCode::Char('y'), "third"),
    ] {
        std::fs::write(&temp, bytes).unwrap();
        let frame = fx.wait_for_text("State: Modified");
        assert_eq!(*fx.app.mode(), UiMode::EditSessionPrompt);
        assert!(frame.contains("/notes.txt"), "{frame}");
        assert!(frame.contains("[Edit: 1 modified]"), "{frame}");
        assert_ne!(read(&*fx.remote, "/notes.txt"), bytes.as_bytes());
        key(&mut fx.app, sync_key);
        fx.wait_for_text("[Edit: 1 clean]");
        assert_eq!(read(&*fx.remote, "/notes.txt"), bytes.as_bytes());
        key(&mut fx.app, KeyCode::Esc);
    }
}

#[test]
fn conflict_preserves_remote_and_local_until_explicit_overwrite() {
    let mut fx = Fixture::new();
    let temp = fx.edit("/notes.txt");
    let mut writer = fx
        .remote
        .write(&path("/notes.txt"), WriteOptions::default())
        .unwrap();
    writer.write_all(b"external").unwrap();
    writer.finish().unwrap();
    std::fs::write(&temp, "local").unwrap();
    fx.wait_for_text("State: Modified");
    key(&mut fx.app, KeyCode::Esc);
    fx.tick();
    assert_eq!(*fx.app.mode(), UiMode::Normal);
    open_prompt(&mut fx.app);
    key(&mut fx.app, KeyCode::Char('s'));
    let frame = fx.wait_for_text("State: Conflict");
    assert!(frame.contains("source changed"), "{frame}");
    for key_code in [KeyCode::Enter, KeyCode::Char('s'), KeyCode::Char('y')] {
        key(&mut fx.app, key_code);
        assert_eq!(snapshots(&fx.app)[0].state, EditSessionState::Conflict);
        assert_eq!(read(&*fx.remote, "/notes.txt"), b"external");
        assert_eq!(std::fs::read(&temp).unwrap(), b"local");
    }
    key(&mut fx.app, KeyCode::Char('o'));
    fx.wait_for_text("[Edit: 1 clean]");
    assert_eq!(read(&*fx.remote, "/notes.txt"), b"local");
}

#[test]
fn discard_resets_copy_and_close_removes_its_private_directory() {
    let mut fx = Fixture::new();
    let temp = fx.edit("/notes.txt");
    std::fs::write(&temp, "discard me").unwrap();
    fx.wait_for_text("State: Modified");
    key(&mut fx.app, KeyCode::Char('c'));
    assert_eq!(std::fs::read(&temp).unwrap(), b"discard me");
    assert!(render(&mut fx.app, 96, 24).contains("unsaved"));
    key(&mut fx.app, KeyCode::Char('d'));
    fx.wait_for_text("[Edit: 1 clean]");
    assert_eq!(std::fs::read(&temp).unwrap(), b"original");
    assert_eq!(read(&*fx.remote, "/notes.txt"), b"original");
    open_prompt(&mut fx.app);
    key(&mut fx.app, KeyCode::Char('c'));
    assert!(snapshots(&fx.app).is_empty());
    assert!(!temp.parent().unwrap().exists());
    assert!(!render(&mut fx.app, 96, 24).contains("[Edit:"));
}

#[test]
fn manual_prompt_switches_sessions_and_quit_warns_about_kept_copies() {
    let mut fx = Fixture::new();
    let notes = fx.edit("/notes.txt");
    fx.edit("/other.txt");
    open_prompt(&mut fx.app);
    let first = render(&mut fx.app, 96, 24);
    key(&mut fx.app, KeyCode::Tab);
    let second = render(&mut fx.app, 96, 24);
    assert_ne!(first, second);
    assert!(first.contains("State: Clean") && second.contains("State: Clean"));
    key(&mut fx.app, KeyCode::Esc);
    std::fs::write(&notes, "keep me").unwrap();
    assert_ne!(key(&mut fx.app, KeyCode::Char('q')), FeedOutcome::Quit);
    assert!(render(&mut fx.app, 96, 24).contains("Quit and keep"));
    assert_eq!(key(&mut fx.app, KeyCode::Char('q')), FeedOutcome::Quit);
    assert_eq!(std::fs::read(notes).unwrap(), b"keep me");
}

#[test]
fn recovered_dirty_is_visible_on_startup_without_waiting_for_an_event() {
    let root = tempfile::tempdir().unwrap();
    let stores = tempfile::tempdir().unwrap();
    let copy = create_private_session_file(
        &stores.path().join("edit-sessions"),
        "orphan",
        "notes.txt",
        "/notes.txt",
        None,
        8,
        None,
        1024,
        &b"original"[..],
    )
    .unwrap();
    std::fs::write(&copy.file_path, "recover me").unwrap();
    let mut app = open_isolated_app_with_suggestions_at(
        root.path(),
        stores.path(),
        &stores.path().join("suggestions.toml"),
    );
    assert_eq!(snapshots(&app)[0].state, EditSessionState::RecoveredDirty);
    let frame = render(&mut app, 96, 24);
    assert!(frame.contains("State: Recovered"), "{frame}");
    assert!(frame.contains("[Edit: 1 recovered]"), "{frame}");
    key(&mut app, KeyCode::Esc);
    assert_eq!(*app.mode(), UiMode::Normal);
    assert_eq!(std::fs::read(copy.file_path).unwrap(), b"recover me");
}

#[test]
fn failed_publish_reopens_prompt_with_core_error() {
    let mut fx = Fixture::new();
    let temp = fx.edit("/notes.txt");
    fx.remote.schedule(FaultRule::fail(
        OpKind::Write,
        quickthorn_vfs::VfsError::Other {
            message: "fixture write failure".into(),
        },
    ));
    std::fs::write(temp, "local").unwrap();
    fx.wait_for_text("State: Modified");
    key(&mut fx.app, KeyCode::Enter);
    let frame = fx.wait_for_text("State: Sync failed");
    assert!(frame.contains("fixture write failure"), "{frame}");
    assert_eq!(read(&*fx.remote, "/notes.txt"), b"original");
}

#[test]
fn sync_rebuilds_a_writable_zip_member() {
    let mut fx = Fixture::new();
    pack_and_publish(
        &*fx.remote,
        &[PackInput {
            member_name: "notes.txt",
            source: &path("/notes.txt"),
        }],
        &path("/fixture.zip"),
        ArchiveKind::Zip,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .unwrap();
    fx.app.shell().with_workspace_mut(|ws, _| {
        ws.open_archive(PaneSide::Left, path("/fixture.zip"))
            .unwrap();
    });
    let temp = fx.edit("/fixture.zip/notes.txt");
    std::fs::write(temp, "in the zip").unwrap();
    fx.wait_for_text("State: Modified");
    key(&mut fx.app, KeyCode::Enter);
    fx.wait_for_text("[Edit: 1 clean]");
    let archive = ZipArchiveProvider::new(fx.remote.clone(), path("/fixture.zip"));
    assert_eq!(read(&archive, "/notes.txt"), b"in the zip");
    assert_eq!(read(&*fx.remote, "/notes.txt"), b"original");
}
