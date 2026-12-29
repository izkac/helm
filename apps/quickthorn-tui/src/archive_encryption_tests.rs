#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{ArchivePasswordRetention, ParkedDecisions};
use std::time::{Duration, Instant};

const ZIP: &[u8] = include_bytes!("../../../crates/quickthorn-vfs/tests/fixtures/zip-aes256.zip");
const HIDDEN: &[u8] =
    include_bytes!("../../../crates/quickthorn-vfs/tests/fixtures/7z-encrypted-headers.7z");
const MIXED: &[u8] = include_bytes!("../../../crates/quickthorn-vfs/tests/fixtures/7z-mixed.7z");
const UDF: &[u8] = include_bytes!("../../../crates/quickthorn-vfs/fuzz/corpus/iso_list/udf_bridge");
const ZIP_PASSWORD: &str = "quickthorn-fixture";
const SEVEN_PASSWORD: &str = "quickthorn-fixtur\u{e9}";
const WRONG: &str = "fixture-only-invalid";

fn fixture(name: &str, bytes: &[u8]) -> (tempfile::TempDir, crate::test_support::IsolatedApp) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source");
    let dst = dir.path().join("out");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join(name), bytes).unwrap();
    let mut app = crate::test_support::open_isolated_app(&src);
    app.shell.with_workspace_mut(|ws, _| {
        ws.navigate(
            PaneSide::Right,
            quickthorn_vfs::VPath::from_os_path(&dst).unwrap(),
        )
        .unwrap();
    });
    app.execute_command("cursor.last", serde_json::Value::Null)
        .unwrap();
    (dir, app)
}

fn key(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::from(code));
}

fn modified(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_key(KeyEvent::new(code, modifiers));
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        key(app, KeyCode::Char(ch));
    }
}

fn draw(app: &mut App) -> String {
    draw_at(app, 120, 36)
}

fn draw_at(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| app.draw(frame))
        .unwrap()
        .buffer
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn wait_screen(app: &mut App, text: &str) -> String {
    // Generous: deriving a 7z key takes seconds in a debug build under load.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.handle_events([]);
        let screen = draw(app);
        if screen.contains(text) {
            return screen;
        }
        assert!(Instant::now() < deadline, "missing {text:?}: {screen}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_job(app: &App, predicate: impl Fn(&JobInfo) -> bool) -> JobInfo {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let QueryResult::Jobs(jobs) = app
            .shell
            .with_workspace(|ws, reg, km| handle_query(Some(ws), reg, km, Query::Jobs))
            .unwrap()
        else {
            panic!("expected Jobs")
        };
        if let Some(job) = jobs.into_iter().find(&predicate) {
            return job;
        }
        assert!(
            Instant::now() < deadline,
            "job did not reach expected state"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn assert_masked(app: &mut App, text: &str) {
    let screen = draw(app);
    assert!(!screen.contains(text), "{screen}");
    assert!(
        screen.contains(&"*".repeat(text.chars().count())),
        "{screen}"
    );
}

#[test]
fn clear_headers_open_before_the_member_prompts_and_retries() {
    let (_dir, mut app) = fixture("clear.zip", ZIP);
    key(&mut app, KeyCode::Enter);
    let screen = wait_screen(&mut app, "member.txt");
    assert!(!screen.contains("Archive password"), "{screen}");
    app.execute_command("cursor.last", serde_json::Value::Null)
        .unwrap();
    key(&mut app, KeyCode::F(3));
    let screen = wait_screen(&mut app, "Archive password");
    assert!(screen.contains("clear.zip"), "{screen}");
    assert!(
        screen.contains("Passwords are kept only in memory and are never saved to disk."),
        "{screen}"
    );
    type_text(&mut app, WRONG);
    assert_masked(&mut app, WRONG);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "Password rejected");
    type_text(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "Quickthorn ZIP interoperability fixture.");
}

#[test]
fn hidden_headers_prompt_before_entering_and_retry_the_navigation() {
    let (_dir, mut app) = fixture("hidden.7z", HIDDEN);
    key(&mut app, KeyCode::Enter);
    let screen = wait_screen(&mut app, "Archive password");
    assert!(!screen.contains("a-secret.txt"), "{screen}");
    type_text(&mut app, WRONG);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "Password rejected");
    type_text(&mut app, SEVEN_PASSWORD);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "a-secret.txt");
}

#[test]
fn parked_unpack_rejects_bad_password_then_extracts_real_bytes() {
    let (dir, mut app) = fixture("locked.zip", ZIP);
    open_unpack_question(&mut app);
    type_text(&mut app, WRONG);
    assert_masked(&mut app, WRONG);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "Password rejected");
    assert!(!dir.path().join("out/member.txt").exists());
    type_text(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Enter);
    assert_eq!(
        wait_job(&app, |job| job.state.is_terminal()).state,
        JobState::Completed
    );
    assert_eq!(
        std::fs::read(dir.path().join("out/member.txt")).unwrap(),
        b"Quickthorn ZIP interoperability fixture.\n"
    );
}

#[test]
fn parked_unpack_can_skip_encrypted_members_or_cancel() {
    for cancel in [false, true] {
        let (dir, mut app) = fixture("mixed.7z", MIXED);
        open_unpack_question(&mut app);
        wait_screen(&mut app, "Skip encrypted files");
        if cancel {
            key(&mut app, KeyCode::Esc);
            assert_eq!(
                wait_job(&app, |job| job.state.is_terminal()).state,
                JobState::Cancelled
            );
        } else {
            key(&mut app, KeyCode::Tab);
            key(&mut app, KeyCode::Enter);
            wait_job(&app, |job| job.state.is_terminal());
            assert_eq!(
                std::fs::read(dir.path().join("out/plain.txt")).unwrap(),
                b"Unencrypted member.\n"
            );
        }
        assert!(!dir.path().join("out/a-secret.txt").exists());
    }
}

fn open_unpack_question(app: &mut App) {
    modified(app, KeyCode::F(9), KeyModifiers::ALT);
    key(app, KeyCode::Enter);
    wait_job(app, |job| {
        matches!(job.decisions, Some(ParkedDecisions::ArchivePassword(_)))
    });
    key(app, KeyCode::F(2));
    draw(app);
    key(app, KeyCode::Char('v'));
    wait_screen(app, "Archive password");
}

#[test]
fn pack_masks_confirmation_and_creates_an_archive_requiring_a_password() {
    let (dir, mut app) = fixture("source.txt", b"pack via terminal");
    modified(&mut app, KeyCode::F(5), KeyModifiers::ALT);
    type_text(&mut app, "packed.zip");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Char(' '));
    let screen = draw(&mut app);
    assert!(
        screen.contains("Windows Explorer") && screen.contains("Encrypt with a password"),
        "{screen}"
    );
    key(&mut app, KeyCode::Tab);
    type_text(&mut app, ZIP_PASSWORD);
    assert_masked(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Tab);
    type_text(&mut app, WRONG);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "Passwords do not match");
    assert!(!dir.path().join("out/packed.zip").exists());
    modified(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
    type_text(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Enter);
    assert_eq!(
        wait_job(&app, |job| job.state.is_terminal()).state,
        JobState::Completed
    );
    let mut packed = crate::test_support::open_isolated_app(&dir.path().join("out"));
    packed
        .execute_command("cursor.last", serde_json::Value::Null)
        .unwrap();
    key(&mut packed, KeyCode::Enter);
    wait_screen(&mut packed, "source.txt");
    packed
        .execute_command("cursor.last", serde_json::Value::Null)
        .unwrap();
    key(&mut packed, KeyCode::F(3));
    wait_screen(&mut packed, "Archive password");
    type_text(&mut packed, ZIP_PASSWORD);
    key(&mut packed, KeyCode::Enter);
    wait_screen(&mut packed, "pack via terminal");
}

#[test]
fn iso_bridge_warns_about_udf_in_the_pane() {
    let (_dir, mut app) = fixture("bridge.iso", UDF);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "UDF");
    let wide = draw_at(&mut app, 200, 36);
    assert!(wide.contains("This image also has a UDF file system that Quickthorn does not read; some files may be missing"), "{wide}");
    let normal = draw(&mut app);
    assert!(
        normal.contains("UDF file system") && normal.contains("files may be missing"),
        "{normal}"
    );
}

#[test]
fn archive_password_retention_can_be_changed_in_settings() {
    let (_dir, mut app) = fixture("source.txt", b"");
    modified(&mut app, KeyCode::Char(','), KeyModifiers::CONTROL);
    for _ in 0..5 {
        key(&mut app, KeyCode::Right);
    }
    wait_screen(&mut app, "Remember archive passwords");
    let screen = draw(&mut app);
    assert!(
        screen.contains("Passwords are kept only in memory and are never saved to disk."),
        "{screen}"
    );
    let narrow = draw_at(&mut app, 70, 24);
    assert!(narrow.contains("0 Reset to default"), "{narrow}");
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    modified(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(
        app.query_settings().unwrap().archive.remember_passwords,
        ArchivePasswordRetention::UntilExit
    );
    key(&mut app, KeyCode::Char('0'));
    assert_eq!(
        app.query_settings().unwrap().archive.remember_passwords,
        ArchivePasswordRetention::WhileOpen
    );
}

#[test]
fn archive_index_progress_is_visible_during_real_tar_enumeration() {
    use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
    use quickthorn_vfs::{MountTable, VPath};
    use std::sync::Arc;

    struct Release(HangGate);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(dir.path());
    let archive = VPath::parse("/source/index.tar.zst").unwrap();
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .dir("/out")
            .file_with_content(
                archive.display().as_str(),
                include_bytes!(
                    "../../../crates/quickthorn-vfs/tests/fixtures/compressed-tar/nested.tar.zst"
                )
                .to_vec(),
            )
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), fake.clone());
    let workspace = quickthorn_core::Workspace::new(
        mounts,
        VPath::parse("/source").unwrap(),
        VPath::parse("/out").unwrap(),
    )
    .unwrap();
    let session = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .session();
    // Generous: deriving a 7z key takes seconds in a debug build under load.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !session.is_complete() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    app.shell.with_workspace_mut(|ws, _| *ws = workspace);
    app.execute_command("cursor.last", serde_json::Value::Null)
        .unwrap();
    let (rule, gate) = FaultRule::hang(OpKind::Read);
    fake.schedule(rule.on_path(&archive).after_calls(1));
    let release = Release(gate.clone());

    key(&mut app, KeyCode::Enter);
    assert!(gate.wait_until_entered(Duration::from_secs(3)));
    let screen = draw(&mut app);
    assert!(
        screen.contains("Indexing archive") && screen.contains("0 members"),
        "{screen}"
    );
    drop(release);
    assert!(!wait_screen(&mut app, "nested").contains("Indexing archive"));
}

#[test]
fn quick_view_unlocks_in_place_without_toggling_off() {
    let (_dir, mut app) = fixture("quick.zip", ZIP);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "member.txt");
    app.execute_command("cursor.last", serde_json::Value::Null)
        .unwrap();
    modified(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
    wait_screen(&mut app, "Archive password");
    type_text(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "Quickthorn ZIP interoperability fixture.");
}

#[test]
fn quick_view_escape_stays_dismissed_after_refresh_and_successful_command() {
    let (_dir, mut app) = fixture("quick.zip", ZIP);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "member.txt");
    key(&mut app, KeyCode::End);
    modified(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
    wait_screen(&mut app, "Archive password");

    key(&mut app, KeyCode::Esc);
    assert!(app.archive_password_dialog.is_none());
    // A taller frame refreshes the real Quick View query for the same cursor.
    draw_at(&mut app, 120, 40);
    assert!(
        !draw_at(&mut app, 120, 40).contains("Archive password"),
        "refresh reopened the prompt"
    );
    let outcome = app.handle_key(KeyEvent::from(KeyCode::End));
    assert!(matches!(outcome, FeedOutcome::Executed { ref id } if id == "cursor.last"));
    assert!(
        !draw_at(&mut app, 120, 40).contains("Archive password"),
        "a successful command reopened the prompt"
    );

    key(&mut app, KeyCode::F(3));
    wait_screen(&mut app, "Archive password");
    type_text(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "Quickthorn ZIP interoperability fixture.");
}

#[test]
fn quick_view_escape_resets_on_cursor_move_and_toggle() {
    let (_dir, mut app) = fixture("mixed.7z", MIXED);
    key(&mut app, KeyCode::Enter);
    wait_screen(&mut app, "plain.txt");
    key(&mut app, KeyCode::End);
    modified(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
    wait_screen(&mut app, "Unencrypted member.");
    key(&mut app, KeyCode::Up);
    wait_screen(&mut app, "Archive password");

    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Down);
    let screen = wait_screen(&mut app, "Unencrypted member.");
    assert!(!screen.contains("Archive password"), "{screen}");
    key(&mut app, KeyCode::Up);
    wait_screen(&mut app, "Archive password");

    key(&mut app, KeyCode::Esc);
    modified(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(app.quick_view.is_none());
    assert!(!draw(&mut app).contains("Archive password"));
    modified(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
    wait_screen(&mut app, "Archive password");
}

#[test]
fn seven_z_pack_exposes_hide_names_and_surfaces_the_core_refusal() {
    let (dir, mut app) = fixture("source.txt", b"hidden name");
    modified(&mut app, KeyCode::F(5), KeyModifiers::ALT);
    type_text(&mut app, "packed.7z");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Char(' '));
    key(&mut app, KeyCode::Tab);
    type_text(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Tab);
    type_text(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Char(' '));
    wait_screen(&mut app, "Also hide file names (7z only): [x]");
    key(&mut app, KeyCode::Enter);
    let screen = wait_screen(&mut app, "Unsupported archive encryption");
    assert!(screen.contains("7z AES creation"), "{screen}");
    assert!(!screen.contains(ZIP_PASSWORD), "{screen}");
    assert!(!dir.path().join("out/packed.7z").exists());
    let QueryResult::Jobs(jobs) = app
        .shell
        .with_workspace(|ws, reg, km| handle_query(Some(ws), reg, km, Query::Jobs))
        .unwrap()
    else {
        panic!("expected Jobs")
    };
    assert!(jobs.is_empty());
}

#[test]
fn archive_test_requests_the_password_and_shows_the_verified_result() {
    let (_dir, mut app) = fixture("locked.zip", ZIP);
    let events = app.shell.subscribe();
    modified(
        &mut app,
        KeyCode::F(9),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    );
    let wait = |app: &mut App, expected: &str| {
        // Generous: deriving a 7z key takes seconds in a debug build under load.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let screen = draw(app);
            if screen.contains(expected) {
                break;
            }
            let event = events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| panic!("missing {expected:?}: {screen}"));
            app.handle_events(quickthorn_core::to_api_event(event));
        }
    };
    wait(&mut app, "Archive password");
    type_text(&mut app, ZIP_PASSWORD);
    key(&mut app, KeyCode::Enter);
    wait(&mut app, "1 of 1 members verified");
}
