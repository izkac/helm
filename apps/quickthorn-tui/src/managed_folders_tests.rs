use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use quickthorn_api::{
    ManagedConfigEdit, ManagedLocationDraft, ManagedRootMode, ManagedSettingSource, Query,
    QueryResult,
};
use quickthorn_core::handle_query;
use quickthorn_core::managed::ManagedStore;
use ratatui::{backend::TestBackend, Terminal};

use super::{App, FeedOutcome};

fn press(app: &mut App, code: KeyCode) -> FeedOutcome {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        press(app, KeyCode::Char(ch));
    }
}

fn command(app: &mut App, id: &str) {
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    type_text(app, id);
    assert_eq!(
        press(app, KeyCode::Enter),
        FeedOutcome::Executed { id: id.into() }
    );
}

fn isolated_app(root: &Path, store: ManagedStore) -> crate::test_support::IsolatedApp {
    let app = crate::test_support::open_isolated_app(root);
    app.shell
        .with_workspace_mut(|workspace, _| workspace.set_managed_store(store));
    app
}

fn screen(app: &mut App) -> String {
    screen_at_width(app, 122)
}

fn screen_at_width(app: &mut App, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, 32)).unwrap();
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

fn wait_for(app: &mut App, text: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let current = screen(app);
        if current.contains(text) {
            return current;
        }
        assert!(Instant::now() < deadline, "{text:?} missing in\n{current}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn all_jobs_finished(app: &App) -> bool {
    let jobs = app.shell.with_workspace(|workspace, registry, keymap| {
        handle_query(Some(workspace), registry, keymap, Query::Jobs)
    });
    let Ok(QueryResult::Jobs(jobs)) = jobs else {
        panic!("expected Jobs, got {jobs:?}");
    };
    jobs.iter().all(|job| job.state.is_terminal())
}

#[test]
fn palette_opens_the_report_pages_and_opens_a_real_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    fs::create_dir(&root).unwrap();
    for i in 0..27 {
        let folder = root.join(format!("folder-{i:02}"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join(format!("marker-{i:02}.txt")), b"real contents").unwrap();
    }
    let store = ManagedStore::at(temp.path().join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "work".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    let mut app = isolated_app(&root, store);
    command(&mut app, "managed.view");
    wait_for(&mut app, "Managed Folders");
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right);
    wait_for(&mut app, "folder-00");
    press(&mut app, KeyCode::PageDown);
    wait_for(&mut app, "folder-25");
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "marker-25.txt");
}

#[test]
fn settings_keyboard_setup_previews_validates_and_saves_before_search() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    let child = root.join("existing-folder");
    let config = temp.path().join("config");
    fs::create_dir_all(&child).unwrap();
    let marker = child.join("kept.txt");
    fs::write(&marker, b"kept unchanged").unwrap();
    let store = ManagedStore::at(&config);
    let mut app = isolated_app(&root, store.clone());
    command(&mut app, "ui.settings_open");
    press(&mut app, KeyCode::Left);
    wait_for(&mut app, "Settings [Managed Folders]");
    wait_for(&mut app, "Developer Storage");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    type_text(&mut app, root.to_str().unwrap());
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "What does this location hold?");
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Keep for");
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "existing-folder");
    assert!(!config.join("managed.toml").exists());
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Location saved");
    let saved = fs::read(config.join("managed.toml")).unwrap();
    assert_eq!(store.config().unwrap().effective.roots.len(), 1);
    assert_eq!(fs::read(&marker).unwrap(), b"kept unchanged");

    type_text(&mut app, "keep");
    wait_for(&mut app, "Keep for");
    for _ in "keep".chars() {
        press(&mut app, KeyCode::Backspace);
    }
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    type_text(&mut app, child.to_str().unwrap());
    wait_for(&mut app, "outside");
    press(&mut app, KeyCode::Enter);
    assert_eq!(fs::read(config.join("managed.toml")).unwrap(), saved);
    assert_eq!(fs::read(&marker).unwrap(), b"kept unchanged");
}

#[test]
fn developer_storage_opens_without_a_location() {
    let temp = tempfile::tempdir().unwrap();
    let store = ManagedStore::at(temp.path().join("config"));
    let mut app = isolated_app(temp.path(), store);
    command(&mut app, "managed.storage");
    wait_for(&mut app, "Monitor folder");
    type_text(&mut app, temp.path().to_str().unwrap());
    press(&mut app, KeyCode::F(3));
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Enable monitoring only");
    assert!(!temp.path().join("config/protection.local.json").exists());
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Manual checks only");
    assert!(temp.path().join("config/protection.local.json").is_file());
}

#[test]
fn settings_search_reaches_managed_values_and_shows_their_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    fs::create_dir(&root).unwrap();
    let store = ManagedStore::at(temp.path().join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddLocation {
                draft: ManagedLocationDraft {
                    id: "work".into(),
                    mode: ManagedRootMode::Observe,
                    path: root.display().to_string(),
                    kind: Some("tmp".into()),
                    kinds: None,
                    layout: None,
                    retain_days: Some(12),
                    auto_quarantine: None,
                    auto_purge: None,
                    auto_configure_tools: false,
                },
            },
            false,
        )
        .unwrap();
    let mut app = isolated_app(&root, store);
    command(&mut app, "ui.settings_open");
    let source = root.join(".quickthorn").join("managed.toml");
    let mut snapshot = app.query_managed_settings().unwrap();
    let value = snapshot
        .values
        .iter_mut()
        .find(|value| value.key == "root.work.retain_days")
        .unwrap();
    value.source = ManagedSettingSource::Project {
        path: source.clone(),
    };
    app.settings.as_mut().unwrap().install_managed(Ok(snapshot));

    type_text(&mut app, "retention");
    wait_for(&mut app, "Managed Folders · Keep for (work)");
    for _ in "retention".chars() {
        press(&mut app, KeyCode::Backspace);
    }
    type_text(&mut app, "root.work.retain_days");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert!(screen(&mut app).contains(&format!("From {}", source.display())));
    press(&mut app, KeyCode::Enter);
    let after = screen(&mut app);
    assert!(after.contains("Settings [Managed Folders]"));
    assert!(!after.contains("Edit Keep for"));
}

#[test]
fn settings_review_fixes_preview_retention_before_save_and_use_the_correct_reset() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    let folder = root.join("retention-folder");
    fs::create_dir_all(&folder).unwrap();
    let marker = folder.join("keep.txt");
    fs::write(&marker, b"kept in place").unwrap();
    fs::write(
        folder.join(".quickthorn-lease.json"),
        serde_json::to_vec(&serde_json::json!({
            "schema":"quickthorn.lease/v1", "kind":"tmp", "path":folder.canonicalize().unwrap(),
            "created":"2000-01-01T00:00:00Z", "producer":"preview-test",
        }))
        .unwrap(),
    )
    .unwrap();
    let config = temp.path().join("config");
    let store = ManagedStore::at(&config);
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "kind.tmp.retain_days".into(),
                value: "30".into(),
            },
            false,
        )
        .unwrap();
    store
        .edit_config(
            ManagedConfigEdit::AddLocation {
                draft: ManagedLocationDraft {
                    id: "work".into(),
                    mode: ManagedRootMode::Observe,
                    path: root.display().to_string(),
                    kind: Some("tmp".into()),
                    kinds: None,
                    layout: None,
                    retain_days: None,
                    auto_quarantine: None,
                    auto_purge: None,
                    auto_configure_tools: false,
                },
            },
            false,
        )
        .unwrap();
    let mut app = isolated_app(&root, store.clone());
    command(&mut app, "ui.settings_open");
    type_text(&mut app, "root.work.retain_days");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    let inherited = wait_for(&mut app, "From ");
    assert!(inherited.contains("managed.toml"));
    assert!(!inherited.contains("0 Reset"));
    press(&mut app, KeyCode::Enter);
    type_text(&mut app, "1");
    press(&mut app, KeyCode::Enter);
    let preview = wait_for(&mut app, "retention-folder");
    assert!(preview.contains("2000-01-02"));
    assert_eq!(store.config().unwrap().effective.roots[0].retain_days, None);
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Setting saved");
    assert_eq!(
        store.config().unwrap().effective.roots[0].retain_days,
        Some(1)
    );
    wait_for(&mut app, "0 Reset to default");
    press(&mut app, KeyCode::Char('0'));
    let reset_preview = wait_for(&mut app, "retention-folder");
    assert!(reset_preview.contains("2000-01-31"));
    assert_eq!(
        store.config().unwrap().effective.roots[0].retain_days,
        Some(1)
    );
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Setting saved");
    assert_eq!(store.config().unwrap().effective.roots[0].retain_days, None);
    assert_eq!(fs::read(marker).unwrap(), b"kept in place");
}

#[test]
fn settings_review_fixes_stop_managing_requires_confirmation_and_preserves_contents() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    let folder = root.join("original");
    fs::create_dir_all(&folder).unwrap();
    let marker = folder.join("keep.txt");
    fs::write(&marker, b"keep me").unwrap();
    let store = ManagedStore::at(temp.path().join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "work".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    let mut app = isolated_app(&root, store.clone());
    command(&mut app, "ui.settings_open");
    type_text(&mut app, "stop managing");
    wait_for(&mut app, "Stop managing work");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "files stay where they are");
    assert_eq!(store.config().unwrap().effective.roots.len(), 1);
    app.handle_key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    ));
    assert_eq!(store.config().unwrap().effective.roots.len(), 1);
    press(&mut app, KeyCode::Esc);
    assert_eq!(store.config().unwrap().effective.roots.len(), 1);
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Location removed");
    let config = store.config().unwrap();
    assert!(config.effective.roots.is_empty());
    assert!(config.documents.local.paths.is_empty());
    assert_eq!(fs::read(marker).unwrap(), b"keep me");
}

#[test]
fn managed_tools_palette_opens_detected_switch_and_reset_writes_core() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    let store = ManagedStore::at(temp.path().join("config"));
    let mut app = isolated_app(&root, store.clone());
    command(&mut app, "managed.tools");
    wait_for(&mut app, "> Cargo · Off · Detected");
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "> Cargo · On · Detected");
    assert_eq!(store.config().unwrap().effective.profiles, ["cargo"]);
    press(&mut app, KeyCode::Char('0'));
    wait_for(&mut app, "> Cargo · Off · Detected");
    assert!(store.config().unwrap().effective.profiles.is_empty());
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
#[test]
fn reviewed_apply_and_restore_can_be_undone_from_operations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    for (name, contents) in [
        ("keep-me", b"pinned".as_slice()),
        ("move-me", b"quarantined".as_slice()),
    ] {
        let folder = root.join(name);
        fs::create_dir_all(&folder).unwrap();
        let note = folder.join(".quickthorn-lease.json");
        let data = folder.join("payload.txt");
        fs::write(&data, contents).unwrap();
        fs::write(
            &note,
            serde_json::to_vec(&serde_json::json!({
                "schema": "quickthorn.lease/v1", "kind": "tmp", "path": folder.canonicalize().unwrap(),
                "created": "2000-01-01T00:00:00Z", "producer": "tui-test"
            }))
            .unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        for path in [&note, &data, &folder] {
            let old = std::time::UNIX_EPOCH + Duration::from_secs(946_684_800);
            fs::File::open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(old))
                .unwrap();
        }
    }
    let kept = root.join("keep-me").join("payload.txt");
    let moved = root.join("move-me").join("payload.txt");
    let store = ManagedStore::at(temp.path().join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "work".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    let mut app = isolated_app(&root, store);

    command(&mut app, "managed.view");
    wait_for(&mut app, "keep-me");
    press(&mut app, KeyCode::Char('k'));
    wait_for(&mut app, "Folder pinned");
    press(&mut app, KeyCode::Char('p'));
    wait_for(&mut app, "1 to set aside");
    press(&mut app, KeyCode::Enter);
    assert_eq!(fs::read(&moved).unwrap(), b"quarantined");
    app.handle_resize(32, 4);
    assert_eq!(press(&mut app, KeyCode::Char('y')), FeedOutcome::Ignored);
    let mut tiny = Terminal::new(TestBackend::new(32, 4)).unwrap();
    let frame = tiny.draw(|frame| app.draw(frame)).unwrap();
    let hint = (0..frame.area.width)
        .map(|x| frame.buffer[(x, 1)].symbol())
        .collect::<String>();
    assert!(hint.contains("Resize to review the plan"));
    assert_eq!(press(&mut app, KeyCode::Char('y')), FeedOutcome::Ignored);
    assert_eq!(fs::read(&moved).unwrap(), b"quarantined");
    wait_for(&mut app, "1 to set aside");
    press(&mut app, KeyCode::Char('y'));
    wait_for(&mut app, "Set aside 1");
    assert!(!moved.exists());
    assert_eq!(fs::read(&kept).unwrap(), b"pinned");

    press(&mut app, KeyCode::Char('o'));
    wait_for(&mut app, "u Undo latest");
    let compact_jobs = screen_at_width(&mut app, 80);
    assert!(compact_jobs.contains("u Undo"), "{compact_jobs}");
    assert!(compact_jobs.contains("Esc: Browse"), "{compact_jobs}");
    assert_eq!(
        press(&mut app, KeyCode::Char('u')),
        FeedOutcome::Executed {
            id: "file.undo".into()
        }
    );
    // The folder is back a moment before the job is over, and a report opened
    // in between would still count it as set aside.
    let deadline = Instant::now() + Duration::from_secs(60);
    while !moved.exists() || !all_jobs_finished(&app) {
        assert!(
            Instant::now() < deadline,
            "Undo did not put the folder back"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(&moved).unwrap(), b"quarantined");
    press(&mut app, KeyCode::Esc);

    command(&mut app, "managed.view");
    wait_for(&mut app, "move-me");
    press(&mut app, KeyCode::Char('p'));
    wait_for(&mut app, "1 to set aside");
    press(&mut app, KeyCode::Char('y'));
    wait_for(&mut app, "Set aside 1");
    press(&mut app, KeyCode::Char('r'));
    wait_for(&mut app, "move-me");
    press(&mut app, KeyCode::Enter);
    wait_for(&mut app, "Restored");
    assert_eq!(fs::read(&moved).unwrap(), b"quarantined");
    assert_eq!(fs::read(&kept).unwrap(), b"pinned");
    press(&mut app, KeyCode::Char('o'));
    wait_for(&mut app, "u Undo latest");
    press(&mut app, KeyCode::Char('u'));
    let deadline = Instant::now() + Duration::from_secs(60);
    while moved.exists() {
        assert!(Instant::now() < deadline, "Undo did not reverse Restore");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(&kept).unwrap(), b"pinned");
}

#[test]
fn developer_storage_saved_scope_shows_new_tools_and_mixed_selection() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let store = ManagedStore::at(&config);
    let root = temp.path().join("projects");
    fs::create_dir(&root).unwrap();
    store
        .protect(&quickthorn_api::StorageRequest {
            action: quickthorn_api::StorageAction::Configure,
            watch: vec![root.clone()],
            manual: true,
            yes: true,
            keep_free: "1M".into(),
            ..Default::default()
        })
        .unwrap();
    let file = config.join("protection.local.json");
    let before = fs::read(&file).unwrap();
    for tool in ["jest", "vitest"] {
        let pkg = root.join("node_modules").join(tool);
        fs::create_dir_all(&pkg).unwrap();
        fs::write(
            pkg.join("package.json"),
            format!(r#"{{"name":"{tool}","version":"1"}}"#),
        )
        .unwrap();
    }
    let reopened = ManagedStore::at(&config);
    let status = reopened
        .protect(&quickthorn_api::StorageRequest::default())
        .unwrap();
    let jest = status
        .tools
        .iter()
        .position(|t| t.id == "jest" && t.installed && t.selected)
        .unwrap();
    assert!(status
        .tools
        .iter()
        .any(|t| t.id == "vitest" && t.installed && t.selected));
    let mut app = isolated_app(temp.path(), reopened);
    command(&mut app, "managed.storage");
    wait_for(&mut app, "T Edit tools");
    press(&mut app, KeyCode::Char('t'));
    let all = screen_at_width(&mut app, 60);
    assert!(all.contains("[x] All"), "{all}");
    for _ in 0..jest {
        press(&mut app, KeyCode::Down);
    }
    press(&mut app, KeyCode::Char(' '));
    let mixed = screen_at_width(&mut app, 60);
    assert!(mixed.contains("[-] All"), "{mixed}");
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Esc);
    assert_eq!(fs::read(&file).unwrap(), before);
}
