#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_testkit::archive_fixtures::{hostile_archive, HostileArchiveCase};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ArchiveKind, MountTable, VPath};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn fixture(
    case: HostileArchiveCase,
) -> (
    crate::test_support::IsolatedApp,
    Arc<quickthorn_ops::Engine>,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::test_support::open_isolated_app(dir.path());
    let bytes = hostile_archive(ArchiveKind::Zip, case).unwrap();
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .file_with_content("/source/sample.zip", bytes)
            .dir("/out")
            .dir("/custom")
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut workspace =
        quickthorn_core::Workspace::new(mounts, path("/source"), path("/out")).unwrap();
    let session = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .session();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !session.is_complete() {
        assert!(Instant::now() < deadline, "source listing did not finish");
        std::thread::yield_now();
    }
    workspace.select_all().unwrap();
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            provider,
            quickthorn_ops::ProviderIdentity::new("fake:tui-archives"),
            quickthorn_ops::Journal::open(dir.path().join("archive-queue.jsonl")).unwrap(),
            workspace.job_event_sink(),
        )
        .unwrap(),
    );
    workspace.attach_engine(engine.clone());
    app.shell.with_workspace_mut(|ws, _| *ws = workspace);
    (app, engine, dir)
}

fn path(text: &str) -> VPath {
    VPath::parse(text).unwrap()
}

fn press(app: &mut App, code: KeyCode) -> FeedOutcome {
    app.handle_key(KeyEvent::from(code))
}

fn archive_key(app: &mut App, modifiers: KeyModifiers) {
    app.handle_key(KeyEvent::new(KeyCode::F(9), KeyModifiers::ALT | modifiers));
}

fn type_text(app: &mut App, value: &str) {
    for ch in value.chars() {
        press(app, KeyCode::Char(ch));
    }
}

fn draw(app: &mut App) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32)).unwrap();
    terminal
        .draw(|frame| app.draw(frame))
        .unwrap()
        .buffer
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn archive_dialogs_enter_submits_the_edited_unpack_options() {
    let (mut app, _engine, dir) = fixture(HostileArchiveCase::Backslash);
    archive_key(&mut app, KeyModifiers::NONE);
    let screen = draw(&mut app);
    assert!(
        screen.contains("Unpack") && screen.contains("/out"),
        "{screen}"
    );
    assert!(screen.contains("Preserve paths: [x]"), "{screen}");

    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    type_text(&mut app, "/custom");
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Tab);
    type_text(&mut app, "*.txt");
    let outcome = press(&mut app, KeyCode::Enter);
    assert!(matches!(outcome, FeedOutcome::Executed { id } if id == "file.unpack"));
    assert_eq!(app.mode, UiMode::Normal);

    let recovered = quickthorn_ops::replay(dir.path().join("archive-queue.jsonl")).unwrap();
    let [job] = recovered.jobs.as_slice() else {
        panic!("expected exactly one unpack job");
    };
    let quickthorn_ops::JobRequest::Unpack {
        sources,
        destination,
        each_to_separate_subdir,
        preserve_paths,
        filter,
    } = &job.request
    else {
        panic!("expected an unpack job, got {:?}", job.request);
    };
    assert_eq!(sources, &[path("/source/sample.zip")]);
    assert_eq!(*destination, path("/custom"));
    assert!(*each_to_separate_subdir);
    assert!(!*preserve_paths);
    assert_eq!(filter.as_deref(), Some("*.txt"));
    assert_eq!(job.conflict, quickthorn_ops::ConflictPolicy::Ask);
}

#[test]
fn archive_dialogs_escape_discards_the_unpack_prompt() {
    let (mut app, engine, _dir) = fixture(HostileArchiveCase::Backslash);
    archive_key(&mut app, KeyModifiers::NONE);
    let screen = draw(&mut app);
    assert!(
        screen.contains("Preserve paths: [x]"),
        "unpack prompt missing"
    );
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.mode, UiMode::Normal);
    assert!(engine.jobs().is_empty());
}

#[test]
fn archive_dialogs_test_chord_and_history_details_show_the_member_failure() {
    let case = HostileArchiveCase::Corrupt;
    let (mut app, engine, _dir) = fixture(case);
    let screen = test_archive(&mut app, &engine, "Corrupt");
    let verified = format!("0 of {} members verified", [case.member_name()].len());
    assert!(
        screen.contains(&verified) && screen.contains(case.member_name()),
        "{screen}"
    );
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::F(2));
    press(&mut app, KeyCode::Tab);
    draw(&mut app);
    press(&mut app, KeyCode::Char('d'));
    let details = draw(&mut app);
    assert!(details.contains(&verified), "{details}");
    assert!(
        details.contains(case.member_name()) && details.contains("Corrupt"),
        "{details}"
    );
}

#[test]
fn archive_dialogs_clean_test_reports_no_errors() {
    let case = HostileArchiveCase::Backslash;
    let (mut app, engine, _dir) = fixture(case);
    let screen = test_archive(&mut app, &engine, "No errors");
    let members = [case.member_name()].len();
    assert!(
        screen.contains(&format!("{members} of {members} members verified")),
        "{screen}"
    );
}

fn test_archive(app: &mut App, engine: &quickthorn_ops::Engine, expected: &str) -> String {
    let events = app.shell.subscribe();
    archive_key(app, KeyModifiers::SHIFT);
    assert_eq!(
        engine.jobs().len(),
        1,
        "archive test chord must queue one test"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let screen = draw(app);
        if screen.contains(expected) {
            return screen;
        }
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| panic!("expected {expected:?} on screen: {screen}"));
        if let Some(event) = quickthorn_core::to_api_event(event) {
            app.handle_event(event);
        }
    }
}
