//! Task 10.1: terminal cells and persisted suggestion effects.
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_core::suggestions::{
    new_instance_id, read_store, write_store, ReadStore, StoreSnapshot, SuggestionPath,
    SystemUtcDaySource, UtcDaySource, VisitRecord,
};
use ratatui::{backend::TestBackend, Terminal};
use std::path::{Path, PathBuf};

struct Fixture {
    app: App,
    dir: tempfile::TempDir,
    store: PathBuf,
    learned: PathBuf,
}

fn target(path: &Path) -> quickthorn_api::FavoriteTarget {
    quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(path).unwrap()).unwrap(),
    )
}

fn fixture(enabled: bool, seed: bool, corrupt: bool, locked: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let learned = root.join("learned");
    std::fs::create_dir_all(&learned).unwrap();
    std::fs::write(root.join("browse-proof.txt"), "browse").unwrap();
    let store = dir.path().join("custom-suggestions.toml");
    let settings = quickthorn_core::SettingsStore::at(dir.path().join("settings.toml"));
    let mut document = settings.load().unwrap();
    document.navigation.folder_suggestions = Some(enabled);
    settings.save(&document).unwrap();
    if seed {
        let quickthorn_api::FavoriteTarget::Local { segments } = target(&learned) else {
            panic!("local fixture")
        };
        let today = SystemUtcDaySource.utc_day();
        write_store(
            &store,
            &mut StoreSnapshot {
                instance: new_instance_id(),
                epoch: 1,
                records: vec![VisitRecord {
                    path: SuggestionPath::Local { segments },
                    visits: 8.0,
                    last_visit: today,
                }],
            },
            today,
        )
        .unwrap();
    }
    if corrupt {
        std::fs::write(&store, "malformed [").unwrap();
    }
    let lock = locked.then(|| {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(store.with_extension("toml.lock"))
            .unwrap();
        file.lock().unwrap();
        file
    });
    let app = crate::test_support::open_isolated_app_with_suggestions_at(&root, dir.path(), &store);
    drop(lock);
    Fixture {
        app,
        dir,
        store,
        learned,
    }
}

fn key(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn render(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(180, 40)).unwrap();
    let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
    (0..40)
        .map(|y| {
            (0..180)
                .map(|x| frame.buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn open_picker(app: &mut App) {
    app.open_favorites_picker().unwrap();
}

fn actions(app: &mut App) -> String {
    app.handle_key(KeyEvent::new(KeyCode::F(10), KeyModifiers::SHIFT));
    render(app)
}

fn records(fixture: &Fixture) -> Vec<VisitRecord> {
    match read_store(&fixture.store, SystemUtcDaySource.utc_day()) {
        ReadStore::Ready(snapshot) => snapshot.records,
        ReadStore::Missing => Vec::new(),
        other => panic!("store: {other:?}"),
    }
}

fn general(app: &mut App) {
    app.open_settings().unwrap();
    for _ in 0..3 {
        key(app, KeyCode::Right);
    }
}

fn field(app: &mut App, label: &str) {
    for _ in 0..80 {
        key(app, KeyCode::Up);
    }
    for _ in 0..80 {
        if render(app)
            .lines()
            .any(|line| line.trim_start().starts_with(&format!("> {label}")))
        {
            return;
        }
        key(app, KeyCode::Down);
    }
    panic!("field {label} not found: {}", render(app));
}

#[test]
fn suggestions_tui_band_badge_order_and_hint() {
    let mut f = fixture(true, true, false, false);
    let saved = f.dir.path().join("saved");
    std::fs::create_dir(&saved).unwrap();
    f.app
        .execute_command(
            "hotlist.add",
            serde_json::json!({"record": {
                "id":"", "name":"Saved first", "target":target(&saved)
            }}),
        )
        .unwrap();
    open_picker(&mut f.app);
    let text = render(&mut f.app);
    assert!(
        text.find("Saved first").unwrap()
            < text
                .find("Suggested · learned on this device")
                .expect(&text)
    );
    assert!(text.contains("learned  Suggested"), "{text}");
    key(&mut f.app, KeyCode::Down);
    assert!(render(&mut f.app).contains("Shift+F10 Suggestion actions"));
}

#[test]
fn suggestions_tui_off_and_empty_have_no_band_or_badge() {
    for enabled in [false, true] {
        let mut f = fixture(enabled, false, false, false);
        open_picker(&mut f.app);
        let text = render(&mut f.app);
        assert!(!text.contains("Suggested"), "{text}");
    }
}

#[test]
fn suggestions_tui_source_cycle_is_conditional() {
    for seeded in [false, true] {
        let mut f = fixture(true, seeded, false, false);
        open_picker(&mut f.app);
        let labels = if seeded {
            vec!["Favorites", "Suggested", "Recent", "Open", "All"]
        } else {
            vec!["Favorites", "Recent", "Open", "All"]
        };
        for label in labels {
            key(&mut f.app, KeyCode::F(2));
            let text = render(&mut f.app);
            assert!(
                text.contains(&format!("Favorites  Source: {label}")),
                "{text}"
            );
        }
    }
}

#[test]
fn suggestions_tui_prompt_and_forget_persist_and_keep_enter_inert() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    let text = actions(&mut f.app);
    assert!(
        text.contains(
            "Suggested: learned — f Forget · n Never suggest · a Add to favorites · Esc Cancel"
        ),
        "{text}"
    );
    key(&mut f.app, KeyCode::Char('f'));
    assert!(records(&f).is_empty());
    assert!(render(&mut f.app).contains("Forgot suggestion learned."));
    assert!(f
        .app
        .favorites
        .as_ref()
        .unwrap()
        .selected_entry_id()
        .is_none());
    key(&mut f.app, KeyCode::Enter);
    assert!(f.app.favorites.is_some());
}

#[test]
fn suggestions_tui_never_suggest_persists_exclusion() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    actions(&mut f.app);
    key(&mut f.app, KeyCode::Char('n'));
    assert!(records(&f).is_empty());
    let settings = f.app.query_settings().unwrap();
    assert_eq!(settings.navigation.suggestion_exclusions.len(), 1);
    assert!(render(&mut f.app).contains("learned will not be suggested again."));
}

#[test]
fn suggestions_tui_promotion_saves_exact_target_as_favorite() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    actions(&mut f.app);
    key(&mut f.app, KeyCode::Char('a'));
    let window = f.app.query_hotlist("").unwrap();
    assert_eq!(window.entries.len(), 1);
    assert_eq!(window.entries[0].target, target(&f.learned));
    assert!(!render(&mut f.app).contains("learned  Suggested"));
}

#[test]
fn suggestions_tui_busy_forget_keeps_row_and_reports_typed_failure() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.store.with_extension("toml.lock"))
        .unwrap();
    lock.lock().unwrap();
    actions(&mut f.app);
    key(&mut f.app, KeyCode::Char('f'));
    let text = render(&mut f.app);
    assert_eq!(records(&f).len(), 1);
    assert!(text.contains("learned  Suggested"), "{text}");
    assert!(
        text.contains("another process holds the suggestions store lock"),
        "{text}"
    );
    assert!(text.contains("SuggestionsLockBusy"), "{text}");
    assert!(f
        .app
        .favorites
        .as_ref()
        .unwrap()
        .styled_lines(180, 40)
        .iter()
        .any(|line| line.kind == LineKind::Failure && line.text.contains("holds")));
    assert!(!text.contains("Forgot suggestion learned."));
}

#[test]
fn suggestions_tui_missing_folder_offers_forget() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    std::fs::remove_dir(&f.learned).unwrap();
    key(&mut f.app, KeyCode::Enter);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while f.app.folder_open.is_some() {
        f.app.handle_events([]);
        assert!(
            std::time::Instant::now() < deadline,
            "missing suggestion open did not settle"
        );
        std::thread::yield_now();
    }
    let text = render(&mut f.app);
    assert!(text.contains("f Forget suggestion"), "{text}");
    key(&mut f.app, KeyCode::Char('f'));
    assert!(records(&f).is_empty());
}

#[test]
fn suggestions_tui_settings_rows_disabled_and_turn_off_outcome() {
    let mut f = fixture(true, true, false, false);
    general(&mut f.app);
    let text = render(&mut f.app);
    for label in [
        "Suggest frequently used folders",
        "  Include network folders",
        "  Include removable drives",
        "  Excluded folders (0 of 64)",
        "  Clear suggestions…",
    ] {
        assert!(text.contains(label), "{label}: {text}");
    }
    field(&mut f.app, "Suggest frequently used folders");
    key(&mut f.app, KeyCode::Enter);
    let text = render(&mut f.app);
    assert!(text.contains("Learned folders were deleted."), "{text}");
    assert!(text.contains("off  (needs suggestions on)"), "{text}");
    assert!(
        !f.app
            .query_settings()
            .unwrap()
            .navigation
            .folder_suggestions
    );
    assert!(records(&f).is_empty());
}

#[test]
fn suggestions_tui_refused_exclusion_keeps_draft() {
    let mut f = fixture(true, true, false, false);
    general(&mut f.app);
    field(&mut f.app, "  Excluded folders");
    key(&mut f.app, KeyCode::Enter);
    for ch in "docs/private".chars() {
        key(&mut f.app, KeyCode::Char(ch));
    }
    key(&mut f.app, KeyCode::Enter);
    let text = render(&mut f.app);
    assert!(text.contains("docs/private_"), "{text}");
    assert!(f
        .app
        .query_settings()
        .unwrap()
        .navigation
        .suggestion_exclusions
        .is_empty());
    assert!(text.to_lowercase().contains("pattern"), "{text}");
}

#[test]
fn suggestions_tui_clear_confirms_count_and_removes_records() {
    let mut f = fixture(true, true, false, false);
    let count = records(&f).len();
    general(&mut f.app);
    field(&mut f.app, "  Clear suggestions");
    key(&mut f.app, KeyCode::Enter);
    let text = render(&mut f.app);
    assert!(
        text.contains(&format!(
            "Clear {count} learned folders? y clears · n cancels"
        )),
        "{text}"
    );
    key(&mut f.app, KeyCode::Char('n'));
    assert_eq!(records(&f).len(), count);
    key(&mut f.app, KeyCode::Enter);
    key(&mut f.app, KeyCode::Char('y'));
    assert!(records(&f).is_empty());
    assert!(render(&mut f.app).contains(&format!("{count} folders cleared.")));
}

#[test]
fn suggestions_tui_override_is_attached_at_startup() {
    let f = fixture(true, true, false, false);
    let window = f
        .app
        .shell
        .with_workspace(|ws, reg, km| {
            handle_query(
                Some(ws),
                reg,
                km,
                Query::FolderSuggestions { offset: 0, len: 1 },
            )
        })
        .unwrap();
    assert!(
        matches!(window, QueryResult::FolderSuggestions(window) if window.total == records(&f).len() as u64)
    );
}

#[test]
fn suggestions_tui_corrupt_startup_names_backup_and_preserves_browsing() {
    let mut f = fixture(true, false, true, false);
    let text = render(&mut f.app);
    assert!(
        text.contains("Recovered corrupt folder suggestions"),
        "{text}"
    );
    let window = f.app.query_suggestions_status().unwrap();
    let quickthorn_api::FolderSuggestionsStatus::RecoveredFromCorruption { backup } = window.status
    else {
        panic!("recovered status")
    };
    let backup = PathBuf::from(backup);
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "malformed [");
    assert!(
        text.contains(backup.file_name().unwrap().to_str().unwrap()),
        "{text}"
    );
    assert!(f.app.workspace_snapshot().is_ok());
}

#[test]
fn suggestions_tui_held_startup_lock_is_nonfatal_and_diagnosed() {
    let mut f = fixture(true, true, false, true);
    let text = render(&mut f.app);
    assert!(
        text.contains("another process holds the suggestions store lock"),
        "{text}"
    );
    assert!(matches!(
        f.app.shell.suggestions_error(),
        Some(
            crate::suggestions_file::SuggestionsStartupDiagnostic::Attach {
                reason: quickthorn_core::suggestions::SuggestionStoreError::LockBusy,
                ..
            }
        )
    ));
    assert!(f.app.workspace_snapshot().is_ok());
}

#[test]
fn suggestions_tui_actions_chord_only_handles_suggestion_rows() {
    let mut f = fixture(true, false, false, false);
    open_picker(&mut f.app);
    assert!(f
        .app
        .handle_suggestion_key(KeyEvent::new(KeyCode::F(10), KeyModifiers::SHIFT))
        .is_none());
    let commands = f.app.help_commands().unwrap();
    assert!(commands.iter().all(|command| command
        .bindings
        .iter()
        .all(|binding| binding != "Shift+F10")));
}

#[test]
fn suggestions_tui_startup_inactive_diagnostics_are_typed_and_leave_files_untouched() {
    for backup_failed in [false, true] {
        let mut f = fixture(true, false, false, false);
        let bytes = if backup_failed {
            "malformed ["
        } else {
            "version = 2\n"
        };
        std::fs::write(&f.store, bytes).unwrap();
        if backup_failed {
            std::fs::create_dir(f.dir.path().join("folder-suggestions.corrupt.toml")).unwrap();
        }
        f.app = crate::test_support::open_isolated_app_with_suggestions_at(
            &f.dir.path().join("root"),
            f.dir.path(),
            &f.store,
        );
        use crate::suggestions_file::SuggestionsStartupDiagnostic;
        assert!(matches!(
            (backup_failed, f.app.shell.suggestions_error()),
            (true, Some(SuggestionsStartupDiagnostic::BackupFailed))
                | (false, Some(SuggestionsStartupDiagnostic::NewerVersion))
        ));
        assert_eq!(std::fs::read_to_string(&f.store).unwrap(), bytes);
        assert!(f.app.workspace_snapshot().is_ok());
    }
}

#[test]
fn suggestions_tui_startup_installs_saved_exclusions_and_reports_pending_deletion() {
    let mut f = fixture(true, true, false, false);
    let settings = quickthorn_core::SettingsStore::at(f.dir.path().join("settings.toml"));
    let mut document = settings.load().unwrap();
    document.navigation.suggestion_exclusions = vec!["**/learned".into()];
    settings.save(&document).unwrap();
    f.app = crate::test_support::open_isolated_app_with_suggestions_at(
        &f.dir.path().join("root"),
        f.dir.path(),
        &f.store,
    );
    assert_eq!(f.app.query_suggestions_status().unwrap().total, 0);
    document.navigation.folder_suggestions = Some(false);
    settings.save(&document).unwrap();
    let retained = f.store.with_file_name("custom-suggestions.toml.123-1.tmp");
    std::fs::create_dir(&retained).unwrap();
    f.app = crate::test_support::open_isolated_app_with_suggestions_at(
        &f.dir.path().join("root"),
        f.dir.path(),
        &f.store,
    );
    assert!(matches!(f.app.shell.suggestions_error(), Some(
        crate::suggestions_file::SuggestionsStartupDiagnostic::PendingDeletion(paths)
    ) if paths.contains(&retained.display().to_string())));
}

#[test]
fn suggestions_tui_recent_header_follows_band_and_favorite_never_has_badge() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    render(&mut f.app);
    // Feed the core's real row shapes to exercise presentation independently of dwell timing.
    let picker = f.app.favorites.as_mut().unwrap();
    let mut window = f
        .app
        .shell
        .with_workspace(|ws, reg, km| {
            handle_query(
                Some(ws),
                reg,
                km,
                Query::FolderSearch {
                    query: picker.search_args(),
                },
            )
        })
        .unwrap();
    let QueryResult::FolderSearch(ref mut window) = window else {
        panic!("folder search")
    };
    let mut saved = window.rows[0].clone();
    saved.id = "saved-fixture".into();
    saved.name = "Saved first".into();
    saved.favorite_id = Some("saved-fixture".into());
    let mut recent = window.rows[0].clone();
    recent.id = "recent-fixture".into();
    recent.name = "Recent last".into();
    recent.suggested = false;
    window.rows.insert(0, saved);
    window.rows.push(recent);
    picker.apply_search(window.clone());
    let lines = picker.styled_lines(180, 40);
    let text = render(&mut f.app);
    let favorite = text.find("Saved first").unwrap();
    let band = text.find("Suggested · learned on this device").unwrap();
    let learned = text.find("learned  Suggested").unwrap();
    let recent_header = text
        .lines()
        .position(|line| line.trim() == "Recent")
        .unwrap();
    assert!(favorite < band && band < learned, "{text}");
    assert!(
        recent_header
            < text
                .lines()
                .position(|line| line.contains("Recent last"))
                .unwrap()
    );
    assert!(!text
        .lines()
        .find(|line| line.contains("Saved first"))
        .unwrap()
        .contains("Suggested"));
    assert!(lines
        .iter()
        .filter(|line| line.text == "Recent" || line.text.starts_with("Suggested ·"))
        .all(|line| line.kind == LineKind::Muted));
}

#[test]
fn suggestions_tui_last_forget_in_suggested_source_falls_back_without_selection() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    key(&mut f.app, KeyCode::F(2));
    key(&mut f.app, KeyCode::F(2));
    f.app
        .handle_key(KeyEvent::new(KeyCode::Menu, KeyModifiers::NONE));
    assert!(render(&mut f.app).contains("f Forget · n Never suggest"));
    key(&mut f.app, KeyCode::Char('f'));
    assert!(render(&mut f.app).contains("Favorites  Source: All"));
    assert!(f
        .app
        .favorites
        .as_ref()
        .unwrap()
        .selected_entry_id()
        .is_none());
    key(&mut f.app, KeyCode::Enter);
    assert!(f.app.favorites.is_some());
}

#[test]
fn suggestions_tui_includes_exclusion_add_remove_and_fresh_outcome_are_persisted() {
    let mut f = fixture(true, false, false, false);
    general(&mut f.app);
    field(&mut f.app, "  Include network folders");
    key(&mut f.app, KeyCode::Enter);
    assert!(
        f.app
            .query_settings()
            .unwrap()
            .navigation
            .suggest_network_folders
    );
    field(&mut f.app, "  Include removable drives");
    key(&mut f.app, KeyCode::Enter);
    assert!(
        f.app
            .query_settings()
            .unwrap()
            .navigation
            .suggest_removable_folders
    );
    field(&mut f.app, "  Excluded folders");
    key(&mut f.app, KeyCode::Enter);
    let pattern = "**/node_modules";
    for ch in pattern.chars() {
        key(&mut f.app, KeyCode::Char(ch));
    }
    key(&mut f.app, KeyCode::Enter);
    assert_eq!(
        f.app
            .query_settings()
            .unwrap()
            .navigation
            .suggestion_exclusions,
        [pattern]
    );
    key(&mut f.app, KeyCode::Down);
    key(&mut f.app, KeyCode::Char('x'));
    assert!(f
        .app
        .query_settings()
        .unwrap()
        .navigation
        .suggestion_exclusions
        .is_empty());
    // A fresh start after turning off must report core's outcome as well.
    key(&mut f.app, KeyCode::Up);
    field(&mut f.app, "Suggest frequently used folders");
    key(&mut f.app, KeyCode::Enter);
    key(&mut f.app, KeyCode::Enter);
    assert!(render(&mut f.app)
        .contains("Suggestions are on. Quickthorn starts learning from your next visits."));
}

#[test]
fn suggestions_tui_pending_deletion_outcome_names_retained_path() {
    let mut f = fixture(true, true, false, false);
    let retained = f.store.with_file_name("custom-suggestions.toml.123-1.tmp");
    std::fs::create_dir(&retained).unwrap();
    general(&mut f.app);
    field(&mut f.app, "Suggest frequently used folders");
    key(&mut f.app, KeyCode::Enter);
    let text = render(&mut f.app);
    assert!(
        text.contains("Suggestions are off, but these files could not be deleted yet:"),
        "{text}"
    );
    assert!(
        text.contains(retained.file_name().unwrap().to_str().unwrap()),
        "{text}"
    );
    assert!(retained.is_dir());
}

/// PTY loop finding: the terminal never filled the drive cache, so every visit
/// was skipped as "unknown volume" and nothing was ever learned. Saved recent
/// folders use the same eligibility (go-to-search), so the terminal fills it
/// once whenever recents are kept: at startup, or after a Settings save that
/// leaves them on. Probing stays off the UI thread. With recents off the cache
/// stays cold (the terminal shows that switch read-only).
#[test]
fn suggestions_tui_startup_hydrates_the_drive_cache_off_the_ui_thread() {
    fn hydrated(cache: &quickthorn_platform::drives::DriveCache) -> bool {
        // Bounded safety net only; the assertion is that a snapshot lands.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while cache.read_cached().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        cache.read_cached().is_some()
    }
    for learning in [true, false] {
        let f = fixture(learning, false, false, false);
        let cache = f.app.shell.with_workspace(|ws, _, _| ws.drives().clone());
        assert!(
            hydrated(&cache),
            "recents on (learning {learning}): startup must hydrate the drive cache"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    let settings = quickthorn_core::SettingsStore::at(dir.path().join("settings.toml"));
    let mut document = settings.load().unwrap();
    document.navigation.record_recent_folders = false;
    settings.save(&document).unwrap();
    let app = crate::test_support::open_isolated_app_with_suggestions_at(
        &root,
        dir.path(),
        &dir.path().join("custom-suggestions.toml"),
    );
    let cache = app.shell.with_workspace(|ws, _, _| ws.drives().clone());
    assert!(
        cache.read_cached().is_none(),
        "recents off: no probe at startup"
    );
}

/// PTY loop finding: after Forget and an inert Enter, Esc must still close
/// the picker so the user (and `q`) reach the panes again.
#[test]
fn suggestions_tui_esc_closes_picker_after_forget_and_inert_enter() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    actions(&mut f.app);
    key(&mut f.app, KeyCode::Char('f'));
    assert!(records(&f).is_empty());
    key(&mut f.app, KeyCode::Enter);
    assert!(f.app.favorites.is_some(), "Enter stays inert");
    key(&mut f.app, KeyCode::Esc);
    assert!(f.app.favorites.is_none(), "Esc closes the picker");
}

/// Group 10/11 review finding 1 (folder-suggestions spec, "Another process
/// drops cleared data"): an open, idle picker follows the published snapshot.
/// In production core's background recheck replaces that snapshot after
/// another process clears the file. Here it changes underneath the picker
/// without going through the picker's own actions. The vanished suggestion
/// must not hand Enter to another row.
#[test]
fn suggestions_tui_open_picker_follows_published_changes_and_keeps_enter_inert() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    assert!(render(&mut f.app).contains("learned  Suggested"));
    assert!(f.app.favorites.as_ref().unwrap().suggestion_row().is_some());

    let learned = target(&f.learned);
    f.app
        .shell
        .with_workspace_mut(|ws, _| ws.forget_suggestion(&learned, false, &[]))
        .unwrap();
    f.app.handle_events(std::iter::empty());

    let picker = f.app.favorites.as_ref().unwrap();
    assert!(picker.suggestion_row().is_none());
    assert!(
        picker.selected_entry_id().is_none(),
        "no fallback selection"
    );
    let text = render(&mut f.app);
    assert!(!text.contains("Suggested"), "{text}");
    key(&mut f.app, KeyCode::Enter);
    assert!(f.app.favorites.is_some(), "Enter stays inert");
}

/// Group 10/11 review finding 3: with a long exclusion list the Clear row is
/// scrolled into view at 80×24, and that scroll used to push the outcome
/// line off the top. Notices stay pinned above the scrolling fields.
#[test]
fn suggestions_tui_clear_outcome_stays_visible_with_a_long_exclusion_list() {
    fn small(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
        (0..24)
            .map(|y| {
                (0..80)
                    .map(|x| frame.buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    let mut f = fixture(true, true, false, false);
    let count = records(&f).len();
    general(&mut f.app);
    for index in 0..12 {
        field(&mut f.app, "  Excluded folders");
        key(&mut f.app, KeyCode::Enter);
        for ch in format!("/zz-pattern-{index:02}").chars() {
            key(&mut f.app, KeyCode::Char(ch));
        }
        key(&mut f.app, KeyCode::Enter);
    }
    assert_eq!(
        f.app
            .query_settings()
            .unwrap()
            .navigation
            .suggestion_exclusions
            .len(),
        12
    );
    field(&mut f.app, "  Clear suggestions");
    key(&mut f.app, KeyCode::Enter);
    let text = small(&mut f.app);
    assert!(text.contains("learned folders? y clears"), "{text}");
    key(&mut f.app, KeyCode::Char('y'));
    let text = small(&mut f.app);
    assert!(
        text.contains(&format!("{count} folders cleared.")),
        "{text}"
    );
    assert!(
        text.contains("> Clear suggestions…") || text.contains(">   Clear suggestions…"),
        "{text}"
    );
}

#[test]
fn suggestions_tui_never_suggest_reports_pending_purge() {
    let mut f = fixture(true, true, false, false);
    open_picker(&mut f.app);
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.store.with_extension("toml.lock"))
        .unwrap();
    lock.lock().unwrap();
    let before = std::fs::read(&f.store).unwrap();
    actions(&mut f.app);
    key(&mut f.app, KeyCode::Char('n'));
    let text = render(&mut f.app);
    assert!(
        text.contains("Matching suggestions are hidden and will be removed at the next save."),
        "{text}"
    );
    assert_eq!(std::fs::read(&f.store).unwrap(), before);
    assert_eq!(
        f.app
            .query_settings()
            .unwrap()
            .navigation
            .suggestion_exclusions
            .len(),
        1
    );
    assert!(!text.contains("learned  Suggested"));
    drop(lock);
}

/// go-to-search docs review: Clear Recent Folders says what core deleted.
#[test]
fn clear_recent_folders_reports_the_deleted_list() {
    let mut f = fixture(false, false, false, false);
    f.app
        .execute_command("folders.recent_clear", serde_json::Value::Null)
        .unwrap();
    let text = render(&mut f.app);
    assert!(
        text.contains("Saved recent folders were deleted."),
        "{text}"
    );
}
