use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{Query, QueryResult};
use ratatui::{backend::TestBackend, Terminal};

use super::{handle_query, App};

fn settings(app: &App, query: Query) -> (bool, bool) {
    let response = app
        .shell
        .with_workspace(|ws, registry, keymap| handle_query(Some(ws), registry, keymap, query))
        .unwrap();
    match response {
        QueryResult::SvnSettings { installed, enabled }
        | QueryResult::GitSettings {
            installed, enabled, ..
        } => (installed, enabled),
        other => panic!("expected VCS settings, got {other:?}"),
    }
}

fn draw(app: &mut App, terminal: &mut Terminal<TestBackend>) -> String {
    terminal.draw(|frame| app.draw(frame)).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn svn_settings_are_visible_when_installed_and_toggle_independently_of_git() {
    let disk = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app_with_settings(
        disk.path(),
        "version = 1\n[vcs]\ngit = true\n",
    );
    let svn_before = settings(&app, Query::SvnSettings);
    let git_before = settings(&app, Query::GitSettings);
    app.open_settings().unwrap();
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    let before = draw(&mut app, &mut terminal);
    assert_eq!(
        before.contains("Alt+G Enable SVN integration"),
        svn_before.0
    );
    assert_eq!(before.contains("Ctrl+G Disable Git"), git_before.0);
    let svn_key = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::ALT);
    app.handle_key(svn_key);
    let svn_after = settings(&app, Query::SvnSettings);
    assert_eq!(svn_after, (svn_before.0, svn_before.0));
    assert_eq!(settings(&app, Query::GitSettings), git_before);
    if git_before.0 {
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
        assert_eq!(settings(&app, Query::GitSettings), (true, false));
        assert_eq!(settings(&app, Query::SvnSettings), svn_after);
    }
    let after = draw(&mut app, &mut terminal);
    assert_eq!(after.contains("Alt+G Disable SVN"), svn_before.0);
    assert_eq!(
        after.contains("Ctrl+G Enable Git integration"),
        git_before.0
    );
    app.handle_key(svn_key);
    assert_eq!(settings(&app, Query::SvnSettings), svn_before);
}

#[test]
fn vcs_quick_actions_toggle_and_palette_hint_work_independently_of_cli() {
    let disk = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app_with_settings(
        disk.path(),
        "version = 1\n[vcs]\ngit = false\nsvn = false\n",
    );
    let read_enabled = |app: &App| -> bool {
        match app
            .shell
            .with_workspace(|ws, registry, keymap| {
                handle_query(Some(ws), registry, keymap, Query::VcsQuickActionsSettings)
            })
            .unwrap()
        {
            QueryResult::VcsQuickActionsSettings(s) => s.enabled,
            other => panic!("expected VcsQuickActionsSettings, got {other:?}"),
        }
    };
    assert!(read_enabled(&app), "vcs.quick_actions must default true");

    app.open_settings().unwrap();
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    let before = draw(&mut app, &mut terminal);
    assert!(
        before.contains("Alt+V Disable Quick VCS actions"),
        "expected Alt+V quick-actions shortcut in TUI settings, got:\n{before}"
    );

    let toggle_key = KeyEvent::new(KeyCode::Char('v'), KeyModifiers::ALT);
    app.handle_key(toggle_key);
    assert!(!read_enabled(&app));
    let after = draw(&mut app, &mut terminal);
    assert!(
        after.contains("Alt+V Enable Quick VCS actions"),
        "expected updated shortcut after disabling, got:\n{after}"
    );

    // Switch to Tools section, then Settings search finds Quick VCS actions (by "history"),
    // renders its explanation ("Applies immediately.") and "0 Reset to default", and pressing 0 resets it to on.
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    for ch in "history".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let searched = draw(&mut app, &mut terminal);
    assert!(
        searched.contains("Quick VCS actions")
            && searched.contains("Applies immediately.")
            && searched.contains("0 Reset to default"),
        "expected searchable Quick VCS actions field with explanation and reset hint, got:\n{searched}"
    );
    // Focus the filtered field and press '0' to reset to default (true).
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
    assert!(read_enabled(&app), "0 Reset to default must restore true");
    // Disable again via Enter on the focused field to exercise palette refusal below.
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!read_enabled(&app));

    // Close settings, open palette, filter for `vcs.git.commit`, and confirm:
    // must report a typed hint naming `vcs.quick_actions` without opening a terminal.
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.open_palette().unwrap();
    for ch in "vcs.git.commit".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let outcome = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    match outcome {
        super::FeedOutcome::Failed { message } => {
            assert!(
                message.contains("vcs.quick_actions"),
                "expected setup hint naming vcs.quick_actions, got: {message}"
            );
        }
        other => panic!("expected Failed refusal when vcs.quick_actions=false, got {other:?}"),
    }
}

#[test]
fn user_commands_appear_in_tui_palette_and_run_capture() {
    let disk = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app_with_settings(
        disk.path(),
        "version = 1\n[ui]\npinned_commands = []\n",
    );
    let defs = vec![quickthorn_api::UserCommandDefinition {
        id: "echo-ver".to_owned(),
        title: "Echo Test Capture".to_owned(),
        program: std::env::current_exe().unwrap().display().to_string(),
        args: vec!["--help".to_owned()],
        cwd: quickthorn_api::UserCommandCwd::ActiveDir,
        run_mode: quickthorn_api::UserCommandRunMode::Capture,
        confirm: false,
    }];
    app.shell
        .with_workspace(|ws, registry, _| {
            quickthorn_core::handle_command(
                ws,
                registry,
                quickthorn_api::Command::SaveUserCommands { commands: defs },
            )
        })
        .unwrap();

    app.open_palette().unwrap();
    for ch in "Echo Test Capture".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let outcome = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(outcome, super::FeedOutcome::Executed { ref id } if id == "user:echo-ver"),
        "expected Executed for user:echo-ver, got {outcome:?}"
    );
    let runs = app
        .shell
        .with_workspace(|ws, registry, keymap| {
            handle_query(Some(ws), registry, keymap, Query::CmdlineRuns)
        })
        .unwrap();
    match runs {
        QueryResult::CmdlineRuns(snap) => {
            assert!(
                snap.runs
                    .iter()
                    .any(|r| r.line.contains("Echo Test Capture")),
                "expected Echo Test Capture in TUI CmdlineRuns, got {:?}",
                snap.runs
            );
        }
        other => panic!("expected CmdlineRuns, got {other:?}"),
    }
}

#[test]
fn user_command_confirm_gate_is_visible_cancels_on_escape_and_runs_only_on_y() {
    let disk = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app_with_settings(
        disk.path(),
        "version = 1\n[ui]\npinned_commands = []\n",
    );
    let defs = vec![quickthorn_api::UserCommandDefinition {
        id: "confirm-echo".to_owned(),
        title: "Confirm Echo".to_owned(),
        program: std::env::current_exe().unwrap().display().to_string(),
        args: vec!["--help".to_owned()],
        cwd: quickthorn_api::UserCommandCwd::ActiveDir,
        run_mode: quickthorn_api::UserCommandRunMode::Capture,
        confirm: true,
    }];
    app.shell
        .with_workspace(|ws, registry, _| {
            quickthorn_core::handle_command(
                ws,
                registry,
                quickthorn_api::Command::SaveUserCommands { commands: defs },
            )
        })
        .unwrap();

    let run_count = |app: &App| -> usize {
        match app
            .shell
            .with_workspace(|ws, registry, keymap| {
                handle_query(Some(ws), registry, keymap, Query::CmdlineRuns)
            })
            .unwrap()
        {
            QueryResult::CmdlineRuns(snap) => snap.runs.len(),
            other => panic!("expected CmdlineRuns, got {other:?}"),
        }
    };

    // 1. Trigger via palette: must show visible confirmation banner and NOT spawn.
    app.open_palette().unwrap();
    for ch in "Confirm Echo".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        run_count(&app),
        0,
        "confirm=true must not spawn on first trigger"
    );

    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    let rendered = draw(&mut app, &mut terminal);
    assert!(
        rendered.contains("Confirm `Confirm Echo`") && rendered.contains("y/Enter"),
        "expected visible confirmation prompt in rendered status bar, got:\n{rendered}"
    );

    // 2. Pressing Esc must cancel the pending confirmation without spawning.
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(run_count(&app), 0, "Esc must cancel without spawning");

    // 3. Running the same command again from palette must ask again, NOT auto-confirm.
    app.open_palette().unwrap();
    for ch in "Confirm Echo".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        run_count(&app),
        0,
        "second invocation after cancel must still require confirm"
    );

    // 4. Pressing 'y' while the banner is active confirms and spawns once.
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(run_count(&app), 1, "pressing y must confirm and spawn once");

    // 5. A keybinding routed as `user_command.run` (with `{ id }`) must also
    //    surface the visible confirmation banner and wait for y/Enter.
    app.route_resolved_command_with_origin(
        "user_command.run".to_owned(),
        serde_json::json!({ "id": "confirm-echo" }),
        Some("Ctrl+Alt+P".to_owned()),
    );
    assert_eq!(
        run_count(&app),
        1,
        "keybinding to user_command.run with confirm=true must not spawn before confirm"
    );
    let chord_rendered = draw(&mut app, &mut terminal);
    assert!(
        chord_rendered.contains("Confirm `Confirm Echo`") && chord_rendered.contains("y/Enter"),
        "expected visible confirmation prompt for user_command.run chord, got:\n{chord_rendered}"
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(
        run_count(&app),
        2,
        "confirming user_command.run chord with y must spawn once"
    );
}
