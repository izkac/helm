use std::fs;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    ManagedConfigEdit, ManagedLastReport, ManagedLowSpaceWarning, ManagedRootMode,
    ManagedScheduleState, ManagedSettingDescription, ManagedSettingSource, ManagedSettingValue,
    ManagedSettingsSnapshot,
};
use quickthorn_core::managed::ManagedStore;
use ratatui::{backend::TestBackend, Terminal};

use super::App;
use crate::managed_settings::{Action, ManagedSettings};

fn screen_text(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(140, 28)).unwrap();
    let result = terminal.draw(|frame| app.draw(frame)).unwrap();
    (0..result.area.height)
        .map(|y| {
            (0..result.area.width)
                .map(|x| result.buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn startup_notice_shows_last_report_ready_count_size_and_low_disk_warning() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    let config = temp.path().join("config");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&config).unwrap();

    let report = ManagedLastReport {
        schema: "quickthorn.managed-last-report/v1".into(),
        generated_at: "2026-12-06T09:00:00Z".into(),
        ready_to_quarantine_count: 3,
        ready_to_quarantine_bytes: 2 * 1024 * 1024 * 1024,
        quarantined_count: 0,
        quarantined_bytes: 0,
        purged_count: 0,
        purged_bytes: 0,
        open_sessions_skipped: Vec::new(),
        low_free_space: vec![ManagedLowSpaceWarning {
            root: "scratch".into(),
            path: root.display().to_string(),
            free_bytes: 4 * 1024 * 1024 * 1024,
            threshold_bytes: 10 * 1024 * 1024 * 1024,
        }],
        roots: Vec::new(),
        issues: Vec::new(),
    };
    fs::write(
        config.join("last-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();

    // Open an isolated shell pointing at the fixture's ManagedStore BEFORE App::new
    // so App::new reads last-report.json during real startup.
    let stores = temp.path().join("stores");
    fs::create_dir_all(&stores).unwrap();
    let shell = {
        let _guard = quickthorn_testkit::env::env_lock();
        let vars = [
            (crate::queue_dir::QUEUE_DIR_ENV, stores.join("queue")),
            (
                crate::settings_file::SETTINGS_FILE_ENV,
                stores.join("settings.toml"),
            ),
            ("QUICKTHORN_KEYMAP_FILE", stores.join("keymap.toml")),
            (
                crate::connections_file::CONNECTIONS_FILE_ENV,
                stores.join("connections.toml"),
            ),
            (
                crate::hotlist_file::HOTLIST_FILE_ENV,
                stores.join("hotlist.toml"),
            ),
            (
                crate::saved_searches_file::SAVED_SEARCHES_FILE_ENV,
                stores.join("saved-searches.json"),
            ),
            ("QUICKTHORN_SFTP_KNOWN_HOSTS", stores.join("known_hosts")),
        ];
        let _scoped: Vec<_> = vars
            .iter()
            .map(|(k, p)| quickthorn_testkit::env::scoped_var(k, Some(p.as_os_str())))
            .collect();
        let _creds = quickthorn_testkit::env::scoped_var(
            "QUICKTHORN_FAKE_CREDENTIALS",
            Some(std::ffi::OsStr::new("1")),
        );
        crate::ShellState::open(&root).unwrap()
    };
    let store = ManagedStore::at(&config);
    shell.with_workspace_mut(|workspace, _| workspace.set_managed_store(store));
    let mut app = App::new(shell);
    let rendered = screen_text(&mut app);
    assert!(
        rendered.contains("3 folders ready to quarantine, 2.0 GB"),
        "startup notice missing ready summary:\n{rendered}"
    );
    assert!(
        rendered.contains("Low disk space in scratch: 4.0 GB free"),
        "startup notice missing low-free-space warning:\n{rendered}"
    );
}

#[test]
fn managed_settings_blocks_auto_cleanup_until_schedule_installed_and_confirms_before_save() {
    let descriptions = vec![
        ManagedSettingDescription {
            id: "schedule.daily".into(),
            label: "Check daily".into(),
            description: "Runs daily check.".into(),
            allowed_values: "On or Off".into(),
            default: "Off".into(),
            risk_note: Some("Runs quickthorn-cli managed run-scheduled daily.".into()),
            synonyms: vec!["schedule".into(), "daily".into()],
        },
        ManagedSettingDescription {
            id: "root.<id>.auto_quarantine".into(),
            label: "Set aside expired folders automatically".into(),
            description: "Moves expired closed sessions.".into(),
            allowed_values: "true or false".into(),
            default: "Off".into(),
            risk_note: Some(
                "During the daily check, Quickthorn will move expired folders from closed sessions into quarantine."
                    .into(),
            ),
            synonyms: vec!["auto".into(), "quarantine".into()],
        },
    ];
    let make_snapshot = |installed: bool| ManagedSettingsSnapshot {
        descriptions: descriptions.clone(),
        values: vec![ManagedSettingValue {
            key: "root.scratch.auto_quarantine".into(),
            description_id: "root.<id>.auto_quarantine".into(),
            value: serde_json::json!(false),
            default_value: Some(serde_json::json!(false)),
            source: ManagedSettingSource::Default,
            has_location_override: None,
        }],
        tools: Vec::new(),
        kinds: Vec::new(),
        schedule: ManagedScheduleState {
            installed,
            backend: Some("Windows Task Scheduler".into()),
            task_name: Some("QuickthornManagedFoldersCheck".into()),
            unavailable_reason: None,
        },
    };

    let mut settings = ManagedSettings::default();
    settings.install(Ok(make_snapshot(false)));

    // Developer Storage and Add precede the legacy schedule and cleanup rows.
    assert_eq!(
        settings.activate(2, "", false),
        Some(Action::SetSchedule(true))
    );

    // Activating auto_quarantine while Check daily is off must refuse and not save.
    assert_eq!(settings.activate(3, "", false), None);
    assert!(
        settings
            .messages()
            .1
            .is_some_and(|err| err.contains("Check daily")),
        "expected Check daily gating error, got: {:?}",
        settings.messages()
    );
    assert!(!settings.editing());

    // Once Check daily is installed, activating opens confirmation with consequence text.
    settings.install(Ok(make_snapshot(true)));
    let action = settings.activate(3, "", false);
    assert!(matches!(action, Some(Action::Validate(_, false))));
    assert!(settings.editing());
    let lines = settings.editor_lines().join("\n");
    assert!(lines.contains("scratch"), "{lines}");
    assert!(lines.contains("closed sessions"), "{lines}");

    // Esc cancels without saving.
    assert_eq!(
        settings.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        None
    );
    assert!(!settings.editing());

    // Enter after confirmation emits Action::Save with value = "true".
    let _ = settings.activate(3, "", false);
    settings.validated(false);
    let confirmed = settings.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        confirmed,
        Some(Action::Save(ManagedConfigEdit::Set {
            setting: "root.scratch.auto_quarantine".into(),
            value: "true".into(),
        }))
    );

    // Silence unused import warning if ManagedRootMode isn't needed in this unit test.
    let _ = ManagedRootMode::Observe;
}
