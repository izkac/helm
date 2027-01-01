#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use std::time::{Duration, Instant};

fn key(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        key(app, KeyCode::Char(ch));
    }
}

fn clear_text(app: &mut App) {
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
}

fn render(app: &mut App) -> String {
    let mut terminal = ratatui::Terminal::new(TestBackend::new(100, 34)).unwrap();
    let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
    frame
        .buffer
        .content
        .chunks(100)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn matching_lines(text: &str, labels: &[&str]) -> String {
    text.lines()
        .filter_map(|line| {
            let line = line.rsplit('│').nth(1).unwrap_or(line).trim();
            labels
                .iter()
                .any(|label| line.contains(label))
                .then_some(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn eventually<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(result) = check() {
            return result;
        }
        assert!(Instant::now() < deadline, "fixture did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn keyboard_filter_and_limit_use_the_transfer_dialog() {
    let root = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let matching = "chosen.rs";
    let payload = "selected payload";
    std::fs::write(root.path().join(matching), payload).unwrap();
    std::fs::write(root.path().join("excluded.txt"), "leave in source").unwrap();
    let mut app = crate::test_support::open_isolated_app(root.path());
    eventually(|| {
        app.shell.with_workspace(|ws, _, _| {
            ws.column(PaneSide::Left)
                .active()
                .file()
                .unwrap()
                .session()
                .is_complete()
                .then_some(())
        })
    });
    app.shell
        .with_workspace_mut(|ws, _| ws.select_all().unwrap());
    app.open_transfer(quickthorn_api::TransferOperation::Copy);
    clear_text(&mut app);
    type_text(
        &mut app,
        &quickthorn_vfs::VPath::from_os_path(destination.path())
            .unwrap()
            .to_string(),
    );
    eventually(|| {
        render(&mut app)
            .contains("Directory: items keep")
            .then_some(())
    });
    key(&mut app, KeyCode::Tab);
    type_text(&mut app, "*.rs | target/ | x");
    assert!(render(&mut app).contains("extra `|`"));
    key(&mut app, KeyCode::Enter);
    assert!(app.query_jobs().unwrap().is_empty());
    clear_text(&mut app);
    type_text(&mut app, "*.rs | target/");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Char(' '));
    key(&mut app, KeyCode::Tab);
    clear_text(&mut app);
    type_text(&mut app, "1K");
    key(&mut app, KeyCode::Enter);
    assert!(app.query_jobs().unwrap().is_empty());
    assert!(render(&mut app).contains("Use 64 KiB/s to 100 GiB/s"));
    clear_text(&mut app);
    type_text(&mut app, "1M");

    let text = render(&mut app);
    let excerpt = text
        .lines()
        .filter_map(|line| {
            let line = line.split('│').nth(1)?.trim_end();
            [
                "Options",
                "Filter:",
                "Verify:",
                "Speed limit:",
                "Include files:",
                "Exclude files:",
                "Exclude folders:",
                "before filtering",
                "Copies will be verified",
            ]
            .iter()
            .any(|label| line.contains(label))
            .then_some(line)
        })
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!("copy_options", excerpt);

    key(&mut app, KeyCode::Enter);
    let job = eventually(|| {
        app.poll_transfer();
        app.query_jobs()
            .unwrap()
            .into_iter()
            .find(|job| job.state.is_terminal())
    });
    let outcome = job.transfer.unwrap().progress;
    assert_eq!(job.state, JobState::Completed);
    assert_eq!(outcome.verified_files, 1);
    assert_eq!(outcome.filter_counts.unwrap().files_excluded, 1);
    assert_eq!(
        app.query_transfer_detail(job.id).unwrap().job_speed_limit,
        Some(1024 * 1024)
    );
    assert_eq!(
        std::fs::read_to_string(destination.path().join(matching)).unwrap(),
        payload
    );
    assert!(!destination.path().join("excluded.txt").exists());

    app.open_jobs_panel().unwrap();
    app.switch_jobs_view(QueueView::History);
    let history = render(&mut app);
    assert!(history.contains("1 excluded"));
    assert!(history.contains("1 verified"));
    key(&mut app, KeyCode::Char('d'));
    let details = render(&mut app);
    assert!(details.contains("Every file verified"));
    assert!(details.contains("Exclude folders: target"));
}

#[test]
fn settings_search_and_reset_use_the_shared_store() {
    let root = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app_with_settings(
        root.path(),
        "version = 1\n[transfer]\nverify = true\nspeed_limit = 1048576\n",
    );
    app.open_settings().unwrap();
    // Copy and move settings live in General; step to it by title, not by count.
    for _ in 0..8 {
        if render(&mut app).contains("[General]") {
            break;
        }
        key(&mut app, KeyCode::Right);
    }
    type_text(&mut app, "bandwidth");
    let text = render(&mut app);
    assert!(text.contains("Copy and move"));
    assert!(text.contains("Verify copies"));
    assert!(text.contains("Speed limit for all transfers"));
    insta::assert_snapshot!(
        "copy_and_move_settings",
        matching_lines(
            &text,
            &[
                "Copy and move",
                "Verify copies",
                "Speed limit for all transfers",
                "Reset to default",
                "Read each copied file back",
                "Copies take about twice",
                "Caps the combined speed",
                "running transfers.",
            ]
        )
    );
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Char('0'));
    assert!(!app.query_settings().unwrap().transfer.unwrap().verify);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Char('0'));
    assert_eq!(
        app.query_settings().unwrap().transfer.unwrap().speed_limit,
        None
    );
}

#[test]
fn parked_job_limit_changes_on_engine_confirmation_and_a_refusal_keeps_it() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let target = root.path().join("target");
    std::fs::write(&source, "a new copy").unwrap();
    std::fs::write(&target, "existing file").unwrap();
    let mut app = crate::test_support::open_isolated_app(root.path());
    let path = |path: &std::path::Path| {
        quickthorn_api::VPathRepr::from(
            quickthorn_vfs::VPath::from_os_path(path)
                .unwrap()
                .to_string(),
        )
    };
    let result = app
        .shell
        .dispatch_command(Command::SubmitJob {
            submission: quickthorn_api::JobSubmission::CopyTo {
                source: path(&source),
                target: path(&target),
                options: Default::default(),
            },
            conflict: quickthorn_api::ConflictPolicy::Ask,
            error: quickthorn_api::ErrorPolicy::Continue,
        })
        .unwrap();
    let Some(QueryResult::JobQueued(id)) = result else {
        panic!("copy did not enqueue");
    };
    let parked = eventually(|| {
        app.query_job(id)
            .unwrap()
            .filter(|job| job.state == JobState::AwaitingDecision)
    });
    app.mode = UiMode::Jobs {
        selected: Some(id),
        scroll: 0,
        view: JobPanelView::Details { files_offset: None },
    };
    app.inspected_job = Some(parked.clone());
    app.job_cache.insert(id, parked);
    assert!(render(&mut app).contains("Job speed limit: No limit"));
    key(&mut app, KeyCode::Char('s'));
    type_text(&mut app, "2M");
    assert!(render(&mut app).contains("Job speed limit: No limit"));
    key(&mut app, KeyCode::Enter);
    assert!(render(&mut app).contains("Job speed limit: 2 MiB/s"));
    insta::assert_snapshot!(
        "confirmed_job_limit",
        matching_lines(
            &render(&mut app),
            &["speed limit", "verification failures",]
        )
    );
    key(&mut app, KeyCode::Char('s'));
    type_text(&mut app, "off");
    app.shell
        .dispatch_command(Command::CancelJob { job: id })
        .unwrap();
    eventually(|| {
        app.query_job(id)
            .unwrap()
            .filter(|job| job.state.is_terminal())
    });
    key(&mut app, KeyCode::Enter);
    assert!(app
        .job_limit_error
        .as_ref()
        .is_some_and(|(job, error)| *job == id
            && error.contains("cannot change the speed limit of finished job")));
    assert_eq!(
        app.query_transfer_detail(id).unwrap().job_speed_limit,
        Some(2 * 1024 * 1024)
    );
}

fn render_at(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = ratatui::Terminal::new(TestBackend::new(width, height)).unwrap();
    let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
    frame
        .buffer
        .content
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Open a Copy dialog for one file with its destination checked, focus on Filter.
fn open_copy_to_checked_destination(
    root: &std::path::Path,
    destination: &std::path::Path,
) -> crate::test_support::IsolatedApp {
    std::fs::write(root.join("file.txt"), "payload").unwrap();
    let mut app = crate::test_support::open_isolated_app(root);
    eventually(|| {
        app.shell.with_workspace(|ws, _, _| {
            ws.column(PaneSide::Left)
                .active()
                .file()
                .unwrap()
                .session()
                .is_complete()
                .then_some(())
        })
    });
    app.shell
        .with_workspace_mut(|ws, _| ws.select_all().unwrap());
    app.open_transfer(quickthorn_api::TransferOperation::Copy);
    clear_text(&mut app);
    type_text(
        &mut app,
        &quickthorn_vfs::VPath::from_os_path(destination)
            .unwrap()
            .to_string(),
    );
    eventually(|| {
        render(&mut app)
            .contains("Directory: items keep")
            .then_some(())
    });
    key(&mut app, KeyCode::Tab);
    app
}

fn confirm_and_count_verified(app: &mut App) -> u64 {
    key(app, KeyCode::Enter);
    let job = eventually(|| {
        app.poll_transfer();
        app.query_jobs()
            .unwrap()
            .into_iter()
            .find(|job| job.state.is_terminal())
    });
    assert_eq!(job.state, JobState::Completed);
    job.transfer.unwrap().progress.verified_files
}

/// Review 6, finding 1: an untouched Verify checkbox leaves the choice to the
/// saved default at confirmation; a changed one is the user's explicit choice.
#[test]
fn review6_untouched_verify_uses_the_saved_default_at_confirmation() {
    let turn_verify_on: Command = serde_json::from_value(serde_json::json!({
        "UpdateSettings": { "transfer": { "verify": true } }
    }))
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let mut app = open_copy_to_checked_destination(root.path(), destination.path());
    assert!(render(&mut app).contains("Verify: Off"));
    app.shell.dispatch_command(turn_verify_on.clone()).unwrap();
    assert_eq!(confirm_and_count_verified(&mut app), 1);

    let root = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let mut app = open_copy_to_checked_destination(root.path(), destination.path());
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Char(' '));
    key(&mut app, KeyCode::Char(' '));
    app.shell.dispatch_command(turn_verify_on).unwrap();
    assert_eq!(confirm_and_count_verified(&mut app), 0);
}

/// Review 6, finding 2: Windows reports AltGr-composed `|` as Ctrl+Alt; the
/// filter field must keep it, or the exclusion list silently changes.
#[test]
fn review6_altgr_pipe_separates_filter_exclusions() {
    let root = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let mut app = open_copy_to_checked_destination(root.path(), destination.path());
    type_text(&mut app, "*.rs ");
    app.handle_key(KeyEvent::new(
        KeyCode::Char('|'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ));
    type_text(&mut app, " *.log");
    let text = render(&mut app);
    assert!(text.contains("Include files: *.rs"), "{text}");
    assert!(text.contains("Exclude files: *.log"), "{text}");
}

/// Review 6, finding 4: a long filter must not push its parse error out of
/// the dialog, or Enter looks unresponsive.
#[test]
fn review6_long_filter_keeps_its_error_on_screen() {
    let root = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let mut app = open_copy_to_checked_destination(root.path(), destination.path());
    let long = (0..40)
        .map(|index| format!("pattern-number-{index}.txt"))
        .collect::<Vec<_>>()
        .join(" ");
    type_text(&mut app, &format!("{long} | a | b"));
    let text = render_at(&mut app, 70, 24);
    assert!(text.contains("extra `|`"), "{text}");
    assert!(text.contains("Filter:"), "{text}");
}

/// Review 6 round 2: a long valid filter's interpretation must not push a
/// speed-limit error out of the fixed-height dialog.
#[test]
fn review6_long_filter_interpretation_keeps_the_limit_error_on_screen() {
    let root = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let mut app = open_copy_to_checked_destination(root.path(), destination.path());
    let long = (0..40)
        .map(|index| format!("pattern-number-{index}.txt"))
        .collect::<Vec<_>>()
        .join(" ");
    type_text(&mut app, &format!("{long} | {long}"));
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Tab);
    clear_text(&mut app);
    type_text(&mut app, "1K");
    let text = render_at(&mut app, 70, 24);
    assert!(text.contains("Include files:"), "{text}");
    assert!(text.contains("Use 64 KiB/s"), "{text}");
}

/// User decision 2026-12-06: an untouched Verify follows the saved default,
/// except where the destination cannot verify (the dialog shows it
/// unavailable), which copies unverified. A Verify the user turned on stays on,
/// so core refuses it with `verify_unavailable` instead of silently dropping it.
#[test]
fn review6_verify_choice_keeps_the_users_own_choice() {
    use super::transfer_request::verify_choice;
    use quickthorn_api::{VerifyAvailability, VerifyUnavailableReason};
    let unavailable = VerifyAvailability::Unavailable {
        reason: VerifyUnavailableReason::StagedReadbackUnsupported,
    };
    let available = VerifyAvailability::Available;
    assert_eq!(verify_choice(None, Some(&available)), None);
    assert_eq!(verify_choice(None, None), None);
    assert_eq!(verify_choice(None, Some(&unavailable)), Some(false));
    assert_eq!(verify_choice(Some(true), Some(&available)), Some(true));
    assert_eq!(verify_choice(Some(false), Some(&available)), Some(false));
    assert_eq!(verify_choice(Some(true), Some(&unavailable)), Some(true));
}
