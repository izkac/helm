//! Tool wiring row in Settings → Managed Folders: keys produce wiring requests,
//! and the reports Quickthorn returns are shown before anything is applied.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    ManagedScheduleState, ManagedSettingsSnapshot, ManagedWiringAction, ManagedWiringItem,
    ManagedWiringReport, ManagedWiringRequest, ManagedWiringState,
};

use crate::managed_settings::{Action, Entry, ManagedSettings};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn storage_setup_needs_no_managed_location() {
    let mut settings = ManagedSettings::default();
    settings.install(Ok(snapshot()));
    assert!(matches!(
        settings.activate(0, "", false),
        Some(Action::Storage(_))
    ));
    settings.storage_report(quickthorn_api::StorageReport::default());
    for c in "/projects".chars() {
        settings.handle_key(key(KeyCode::Char(c)));
    }
    let Some(Action::Storage(preview)) = settings.handle_key(key(KeyCode::Enter)) else {
        panic!("missing preview")
    };
    assert_eq!(preview.action, quickthorn_api::StorageAction::Configure);
    assert_eq!(preview.keep_free, "15G");
    assert!(preview.dry_run && !preview.yes && !preview.automatic);
    assert!(settings.handle_key(key(KeyCode::Enter)).is_none());
    settings.storage_report(quickthorn_api::StorageReport {
        enabled: true,
        ..Default::default()
    });
    let Some(Action::Storage(apply)) = settings.handle_key(key(KeyCode::Enter)) else {
        panic!("missing confirmation")
    };
    assert!(apply.yes && !apply.dry_run);
    assert_eq!(apply.watch, preview.watch);
}

#[test]
fn storage_repair_and_cleanup_require_keyboard_review() {
    use quickthorn_api::{StorageAction, StorageReport};
    let mut settings = ManagedSettings::default();
    settings.install(Ok(snapshot()));
    settings.activate(0, "", false);
    let status = StorageReport {
        enabled: true,
        scheduled_requested: true,
        health: "Schedule needs repair".into(),
        ..Default::default()
    };
    settings.storage_report(status.clone());
    assert!(settings
        .editor_lines()
        .join(" ")
        .contains("Schedule needs repair"));
    let Some(Action::Storage(repair)) = settings.handle_key(key(KeyCode::Char('p'))) else {
        panic!("missing repair preview")
    };
    assert!(repair.dry_run && !repair.yes && repair.action == StorageAction::Repair);
    settings.storage_report(status.clone());
    assert!(settings.handle_key(key(KeyCode::Esc)).is_none());
    settings.activate(0, "", false);
    settings.storage_report(status.clone());
    let Some(Action::Storage(preview)) = settings.handle_key(key(KeyCode::Char('f'))) else {
        panic!("missing cleanup preview")
    };
    assert!(preview.dry_run && !preview.yes && preview.action == StorageAction::Clean);
    settings.storage_report(StorageReport {
        estimated: 42,
        plan: Some("reviewed".into()),
        ..status
    });
    let Some(Action::Storage(clean)) = settings.handle_key(key(KeyCode::Enter)) else {
        panic!("missing confirmation")
    };
    assert!(clean.yes && clean.plan.as_deref() == Some("reviewed"));
    let Some(Action::Storage(stop)) = settings.handle_key(key(KeyCode::Char('c'))) else {
        panic!("missing stop request")
    };
    assert!(stop.action == StorageAction::Cancel && stop.yes);
}

fn snapshot() -> ManagedSettingsSnapshot {
    ManagedSettingsSnapshot {
        descriptions: Vec::new(),
        values: Vec::new(),
        tools: Vec::new(),
        kinds: Vec::new(),
        schedule: ManagedScheduleState {
            installed: false,
            backend: None,
            task_name: None,
            unavailable_reason: None,
        },
    }
}

fn entry(id: &str, label: &str, state: ManagedWiringState) -> ManagedWiringItem {
    ManagedWiringItem {
        id: id.into(),
        label: label.into(),
        state,
        previous: None,
        target: None,
        detail: format!("{label} detail"),
        fix: None,
        changed: false,
        vars: Vec::new(),
    }
}

fn report(request: &ManagedWiringRequest, items: Vec<ManagedWiringItem>) -> ManagedWiringReport {
    ManagedWiringReport {
        action: request.action,
        dry_run: request.dry_run,
        items,
        system_temp: request.system_temp.unwrap_or(false),
        cli_path: None,
        probe: "not run".into(),
        restart_needed: false,
    }
}

fn wiring_index(settings: &ManagedSettings) -> usize {
    settings
        .entries("")
        .iter()
        .position(|entry| matches!(entry, Entry::Wiring(_)))
        .expect("a Tool wiring row")
}

fn request(action: Option<Action>) -> ManagedWiringRequest {
    match action {
        Some(Action::Wiring(request)) => request,
        other => panic!("expected a wiring request, got {other:?}"),
    }
}

/// Open the Tool wiring screen and answer its status check.
fn opened() -> ManagedSettings {
    let mut settings = ManagedSettings::default();
    settings.install(Ok(snapshot()));
    let index = wiring_index(&settings);
    let status = request(settings.activate(index, "", false));
    assert_eq!(status.action, ManagedWiringAction::Status);
    settings.wiring_report(report(
        &status,
        vec![
            entry(
                "user-env",
                "Tool cache folders for all programs",
                ManagedWiringState::Missing,
            ),
            entry(
                "claude-hook",
                "Claude Code session hook",
                ManagedWiringState::Ok,
            ),
        ],
    ));
    settings
}

#[test]
fn tool_wiring_row_checks_status_and_lists_every_item() {
    let mut settings = ManagedSettings::default();
    settings.install(Ok(snapshot()));
    let index = wiring_index(&settings);
    let label = settings.entries("")[index].label(settings.snapshot().unwrap());
    assert!(label.starts_with("Tool wiring"), "{label}");
    assert!(settings
        .entries("agent")
        .iter()
        .any(|e| matches!(e, Entry::Wiring(_))));

    let settings = opened();
    assert!(settings.editing());
    let lines = settings.editor_lines().join("\n");
    assert!(lines.contains("Missing"), "{lines}");
    assert!(
        lines.contains("Tool cache folders for all programs"),
        "{lines}"
    );
    assert!(lines.contains("Claude Code session hook"), "{lines}");
    let label = settings.entries("")[wiring_index(&settings)].label(settings.snapshot().unwrap());
    assert!(label.contains("1 to repair"), "{label}");
}

#[test]
fn legacy_wiring_removal_only_applies_to_the_reviewed_hook() {
    let mut settings = opened();
    assert!(settings.handle_key(key(KeyCode::Char('x'))).is_none());
    assert!(settings.handle_key(key(KeyCode::Char('r'))).is_none());
    assert!(settings.handle_key(key(KeyCode::Char('t'))).is_none());
    settings.handle_key(key(KeyCode::Down));
    let req = request(settings.handle_key(key(KeyCode::Char('x'))));
    assert!(req.dry_run);
    assert_eq!(req.only, ["claude-hook"]);
    settings.wiring_report(report(&req, vec![]));
    assert!(settings
        .editor_lines()
        .join(" ")
        .contains("Remove this integration only"));
    settings.handle_key(key(KeyCode::Esc));
    assert!(settings.handle_key(key(KeyCode::Enter)).is_none());
    let req = request(settings.handle_key(key(KeyCode::Char('x'))));
    settings.wiring_report(report(&req, vec![]));
    let apply = request(settings.handle_key(key(KeyCode::Enter)));
    assert_eq!(apply.action, ManagedWiringAction::Remove);
    assert!(!apply.dry_run);
    assert_eq!(apply.only, req.only);
    assert_eq!(apply.system_temp, None);
}

#[test]
fn check_again_and_a_failed_check_are_reported() {
    let mut settings = opened();
    let again = request(settings.handle_key(key(KeyCode::Char('c'))));
    assert_eq!(again.action, ManagedWiringAction::Status);
    settings.failed("no access to the user environment".into());
    assert_eq!(
        settings.messages().1,
        Some("no access to the user environment")
    );
    assert!(settings.editing(), "the screen stays open after a failure");
}

#[test]
fn storage_tool_choices_and_activity() {
    let mut settings = ManagedSettings::default();
    settings.install(Ok(snapshot()));
    settings.activate(0, "", false);
    let mut value = serde_json::to_value(quickthorn_api::StorageReport {
        enabled: true,
        ..Default::default()
    })
    .unwrap();
    value["tools"] = serde_json::json!([{"id":"jest","name":"Jest","selected":true,"installed":true,"capability":"Monitor only"}]);
    value["inventory"] = serde_json::json!({"state":"scanning"});
    settings.storage_report(serde_json::from_value(value).unwrap());
    assert!(settings.editor_lines().join(" ").contains("Jest"));
    assert!(settings.editor_lines().join(" ").contains("Scanning"));
    settings.handle_key(key(KeyCode::Char('t')));
    settings.handle_key(key(KeyCode::Char(' ')));
    assert!(settings.handle_key(key(KeyCode::Enter)).is_none());
    settings.handle_key(key(KeyCode::F(4)));
    settings.handle_key(key(KeyCode::Esc));
    assert!(settings.editing());
    let Some(Action::Storage(req)) = settings.handle_key(key(KeyCode::Enter)) else {
        panic!("missing review")
    };
    let json = serde_json::to_value(req).unwrap();
    assert_eq!(json["excludedTools"][0], "jest");
    assert_eq!(json["dryRun"], true);
}

#[test]
fn storage_tool_cursor_stays_visible_on_a_narrow_terminal() {
    let root = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.open_settings().unwrap();
    let screen = app.settings.as_mut().unwrap();
    screen.install_managed(Ok(snapshot()));
    screen.open_storage();
    let mut value = serde_json::to_value(quickthorn_api::StorageReport {
        enabled: true,
        ..Default::default()
    })
    .unwrap();
    value["tools"] = (0..12)
        .map(|i| {
            serde_json::json!({
                "id":format!("tool-{i}"), "name":format!("Tool {i}"), "selected":true,
                "installed":true, "capability":"Monitor only"
            })
        })
        .collect();
    let settings = screen.managed_mut();
    settings.storage_report(serde_json::from_value(value).unwrap());
    settings.handle_key(key(KeyCode::Char('t')));
    for _ in 0..11 {
        settings.handle_key(key(KeyCode::Down));
    }
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(52, 16)).unwrap();
    let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
    let output = frame
        .buffer
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(output.contains("> [x] Tool 11"), "{output}");
}
