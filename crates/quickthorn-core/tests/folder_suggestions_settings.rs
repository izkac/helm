//! Task 6.1: suggestion fields on the settings store, and the settings transition.
#![allow(clippy::expect_used, clippy::panic)]

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{Command, FavoritePathSegment, SuggestionSettingsTransition};
use quickthorn_core::suggestions::{
    apply_suggestion_settings_transition, compile_exclusions, read_store, write_store, FixedUtcDay,
    ReadStore, SettingsSuggestionsProbe, StoreSnapshot, SuggestionPath, SuggestionRoots,
    SuggestionTimings, VisitRecord, DEFAULT_FOLDER_SUGGESTIONS, FILE_NAME, LOCK_FILE_NAME,
    MAX_EXCLUSION_PATTERNS, MAX_PATTERN_BYTES,
};
use quickthorn_core::{
    resolve_folder_suggestions, NavigationSettings, SettingsError, SettingsStore, ThemeChoice,
    Workspace,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, VolumeKind,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};

const TODAY: i64 = 20_000;

struct FixedDrives(Vec<DriveEntry>);

impl DriveProbe for FixedDrives {
    fn probe(&self) -> DriveSnapshot {
        DriveSnapshot {
            entries: self.0.clone(),
            errors: Vec::new(),
        }
    }
}

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn volume_root(virtual_path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(virtual_path.replace('/', "\\"))
    } else {
        PathBuf::from(virtual_path)
    }
}

fn drive(root: &str, kind: VolumeKind) -> DriveEntry {
    DriveEntry {
        root: volume_root(root),
        label: root.to_owned(),
        kind,
        media: MediaKind::Fixed,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    }
}

fn text_path(parts: &[&str]) -> SuggestionPath {
    SuggestionPath::Local {
        segments: parts
            .iter()
            .map(|value| FavoritePathSegment::Text {
                value: (*value).to_owned(),
            })
            .collect(),
    }
}

fn local_tree(dirs: &[&str]) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/");
    for dir in dirs {
        builder = builder.dir(dir);
    }
    Arc::new(builder.build().with_kind(ProviderKind::Local))
}

fn roots() -> SuggestionRoots {
    SuggestionRoots {
        temp: vec![volume_root("/scratch")],
        trash: vec![volume_root("/trash-bin")],
        data_dir: volume_root("/quickthorn-data"),
        home: volume_root("/home/me"),
    }
}

fn write_settings(dir: &Path, body: &str) -> SettingsStore {
    let path = dir.join("settings.toml");
    std::fs::write(&path, body).expect("seed settings");
    SettingsStore::at(path)
}

fn legacy_body() -> String {
    "version = 1\n\n[navigation]\nrecord_recent_folders = false\n".to_owned()
}

fn seeded_body(navigation_extra: &str) -> String {
    format!(
        "version = 1\n\n[ui]\ntheme = \"dark\"\n\n[navigation]\nrecord_recent_folders = false\n{navigation_extra}"
    )
}

fn file_bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).expect("settings bytes")
}

fn assert_unchanged(path: &Path, before: &[u8], err: &SettingsError) {
    assert_eq!(file_bytes(path), before, "refused save rewrote {path:?}");
    let text = err.to_string();
    assert!(
        text.contains("navigation.suggestion_exclusions"),
        "error must name the key, got {text}"
    );
}

fn open_ws(dirs: &[&str], kind: VolumeKind) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), local_tree(dirs));
    Workspace::new_with_drives(
        mounts,
        path("/"),
        path("/"),
        DriveCache::new(Box::new(FixedDrives(vec![drive("/", kind)]))),
    )
    .expect("workspace")
}

fn attach(
    ws: &mut Workspace,
    suggestions: &Path,
    settings: &Path,
    default_folder_suggestions: bool,
) {
    ws.attach_suggestions_store(
        suggestions.to_path_buf(),
        quickthorn_core::suggestions::SuggestionsAttachOptions {
            probe: SettingsSuggestionsProbe::new(settings, default_folder_suggestions),
            day: Arc::new(FixedUtcDay(TODAY)),
            clock: Arc::new(quickthorn_core::SystemClock),
            trace: None,
            roots: roots(),
            background_tick: None,
            timings: SuggestionTimings::default(),
        },
    )
    .expect("attach");
    let _ = ws.drives().read();
}

fn wait_listed(ws: &Workspace) {
    let session = ws
        .column(quickthorn_api::PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .session();
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && std::time::Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing must finish");
}

fn visit(ws: &mut Workspace, folder: &str) {
    ws.navigate(quickthorn_api::PaneSide::Left, path(folder))
        .expect("navigate");
    wait_listed(ws);
    ws.record_successful_folder_visits();
}

fn displays(store: &Path) -> Vec<String> {
    match read_store(store, TODAY) {
        ReadStore::Ready(snapshot) => snapshot
            .records
            .iter()
            .map(|record| quickthorn_core::favorite_target_display(&record_target(record)))
            .collect(),
        ReadStore::Missing => Vec::new(),
        other => panic!(
            "suggestions file {} did not load: {other:?}",
            store.display()
        ),
    }
}

fn record_target(record: &VisitRecord) -> quickthorn_api::FavoriteTarget {
    let SuggestionPath::Local { segments } = &record.path;
    quickthorn_api::FavoriteTarget::Local {
        segments: segments.clone(),
    }
}

fn update(
    ws: &mut Workspace,
    folder_suggestions: Option<bool>,
    suggest_network_folders: Option<bool>,
    suggest_removable_folders: Option<bool>,
    suggestion_exclusions: Option<Vec<String>>,
    record_recent_folders: Option<bool>,
) -> Option<quickthorn_api::QueryResult> {
    try_update(
        ws,
        folder_suggestions,
        suggest_network_folders,
        suggest_removable_folders,
        suggestion_exclusions,
        record_recent_folders,
    )
    .expect("settings update")
}

fn try_update(
    ws: &mut Workspace,
    folder_suggestions: Option<bool>,
    suggest_network_folders: Option<bool>,
    suggest_removable_folders: Option<bool>,
    suggestion_exclusions: Option<Vec<String>>,
    record_recent_folders: Option<bool>,
) -> Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError> {
    let registry = quickthorn_core::build_registry().expect("registry");
    quickthorn_core::handle_command(
        ws,
        &registry,
        Command::UpdateSettings {
            quick_search: None,
            theme: None,
            first_run_seen: None,
            pane_split_percent: None,
            column_widths: None,
            fn_bar_hidden: None,
            dock: Box::default(),
            preset: None,
            editor: None,
            editor_rules: None,
            open_created_file_in_editor: None,
            default_mode: None,
            wrap_f3: None,
            wrap_quick_view: None,
            maximized_f3: None,
            show_hidden: None,
            sort_key: None,
            sort_direction: None,
            confirm_permanent_delete: None,
            confirm_trash: None,
            offer_elevated_retry: None,
            density: None,
            icon_size: None,
            cursor_style: None,
            selection_style: None,
            selection_opacity: None,
            record_recent_searches: None,
            use_system_index: None,
            record_health: None,
            record_recent_folders,
            folder_suggestions,
            suggest_network_folders,
            suggest_removable_folders,
            suggestion_exclusions: suggestion_exclusions.map(Vec::into_boxed_slice),
            project_places: None,
            history_keep_days: None,
            history_keep_jobs: None,
            pinned_commands: None,
            dry_run: None,
        },
    )
}

fn enabled_navigation(extra: &str) -> String {
    format!(
        "version = 1\n\n[navigation]\nrecord_recent_folders = true\nfolder_suggestions = true\n{extra}"
    )
}

#[test]
fn settings_legacy_file_loads_suggestion_defaults() {
    let dir = tempfile::tempdir().expect("dir");
    let store = write_settings(dir.path(), &legacy_body());
    let settings = store.load().expect("legacy file");
    assert!(settings.navigation.suggestion_exclusions.is_empty());
    assert!(!settings.navigation.suggest_network_folders);
    assert!(!settings.navigation.suggest_removable_folders);
    assert_eq!(settings.navigation.folder_suggestions, None);
    assert_eq!(
        resolve_folder_suggestions(
            settings.navigation.folder_suggestions,
            DEFAULT_FOLDER_SUGGESTIONS
        ),
        DEFAULT_FOLDER_SUGGESTIONS
    );
    assert!(!settings.navigation.record_recent_folders);
}

#[test]
fn settings_network_and_exclusions_round_trip_without_touching_other_keys() {
    let dir = tempfile::tempdir().expect("dir");
    let store = write_settings(dir.path(), &seeded_body(""));
    let before = store.load().expect("seed");
    let patterns = vec!["/secret/**".to_owned(), "/other/**".to_owned()];
    let mut ws = open_ws(&["/"], VolumeKind::Local);
    ws.set_settings_store(SettingsStore::at(store.path()));
    update(
        &mut ws,
        None,
        Some(true),
        None,
        Some(patterns.clone()),
        None,
    );
    let after = store.load().expect("reload");
    assert_eq!(after.ui.theme, ThemeChoice::Dark);
    assert_eq!(
        after.navigation.record_recent_folders,
        before.navigation.record_recent_folders
    );
    assert_eq!(after.navigation.folder_suggestions, None);
    assert!(after.navigation.suggest_network_folders);
    assert!(!after.navigation.suggest_removable_folders);
    assert_eq!(after.navigation.suggestion_exclusions, patterns);
    assert_eq!(after.find, before.find);
    assert_eq!(after.safety, before.safety);
    assert_eq!(after.panel, before.panel);
}

#[test]
fn settings_bad_exclusion_string_is_refused_and_file_is_unchanged() {
    let dir = tempfile::tempdir().expect("dir");
    let store = write_settings(dir.path(), &seeded_body(""));
    let before = file_bytes(store.path());
    let err = store
        .save_source(&seeded_body("suggestion_exclusions = \"nope\"\n"))
        .expect_err("string is not a list");
    assert_unchanged(store.path(), &before, &err);
}

#[test]
fn settings_overlong_exclusion_is_refused_and_file_is_unchanged() {
    let dir = tempfile::tempdir().expect("dir");
    let store = write_settings(dir.path(), &seeded_body(""));
    let before = file_bytes(store.path());
    let pattern = format!("/{}", "x".repeat(MAX_PATTERN_BYTES));
    let err = store
        .save_source(&seeded_body(&format!(
            "suggestion_exclusions = [\"{pattern}\"]\n"
        )))
        .expect_err("pattern longer than the byte cap");
    assert_unchanged(store.path(), &before, &err);
    assert!(
        err.to_string().contains(&pattern),
        "error must name the entry, got {err}"
    );
}

#[test]
fn settings_too_many_exclusions_are_refused_and_file_is_unchanged() {
    let dir = tempfile::tempdir().expect("dir");
    let store = write_settings(dir.path(), &seeded_body(""));
    let before = file_bytes(store.path());
    let patterns: Vec<String> = (0..=MAX_EXCLUSION_PATTERNS)
        .map(|index| format!("\"/p{index}\""))
        .collect();
    let err = store
        .save_source(&seeded_body(&format!(
            "suggestion_exclusions = [{}]\n",
            patterns.join(", ")
        )))
        .expect_err("one pattern past the cap");
    assert_unchanged(store.path(), &before, &err);
    assert!(
        err.to_string()
            .contains(&MAX_EXCLUSION_PATTERNS.to_string()),
        "error must name the cap, got {err}"
    );
}

#[test]
fn settings_invalid_exclusion_is_refused_and_file_is_unchanged() {
    let dir = tempfile::tempdir().expect("dir");
    let store = write_settings(dir.path(), &seeded_body(""));
    let before = file_bytes(store.path());
    let err = store
        .save_source(&seeded_body("suggestion_exclusions = [\"not-absolute\"]\n"))
        .expect_err("relative pattern");
    assert_unchanged(store.path(), &before, &err);
    assert!(
        err.to_string().contains("not-absolute"),
        "error must name the entry, got {err}"
    );
}

#[test]
fn settings_explicit_false_survives_a_true_default() {
    assert!(
        !resolve_folder_suggestions(Some(false), true),
        "stored false stays false when the supplied default is true"
    );
    assert!(
        resolve_folder_suggestions(None, true),
        "an absent key takes the supplied default"
    );
    assert!(
        resolve_folder_suggestions(Some(true), false),
        "stored true stays true when the supplied default is false"
    );
}

#[test]
fn settings_explicit_false_does_not_create_a_suggestions_file() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(
        dir.path(),
        "version = 1\n\n[navigation]\nrecord_recent_folders = true\nfolder_suggestions = false\n",
    );
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/projects"], VolumeKind::Local);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path(), true);
    visit(&mut ws, "/projects");
    ws.flush_suggestions().expect("flush");
    assert!(
        !suggestions.exists(),
        "stored false must not create a suggestions file when the probe default is true"
    );
}

#[test]
fn settings_turning_folder_suggestions_off_deletes_the_file() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_navigation(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/projects"], VolumeKind::Local);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(
        &mut ws,
        &suggestions,
        settings.path(),
        DEFAULT_FOLDER_SUGGESTIONS,
    );
    visit(&mut ws, "/projects");
    ws.flush_suggestions().expect("flush");
    assert!(
        suggestions.exists(),
        "an enabled visit must write the suggestions file"
    );
    update(&mut ws, Some(false), None, None, None, None);
    assert!(
        !suggestions.exists(),
        "turning folder_suggestions off deletes the suggestions file"
    );
}

#[test]
fn settings_turning_record_recent_folders_off_deletes_the_file() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_navigation(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/projects"], VolumeKind::Local);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(
        &mut ws,
        &suggestions,
        settings.path(),
        DEFAULT_FOLDER_SUGGESTIONS,
    );
    visit(&mut ws, "/projects");
    ws.flush_suggestions().expect("flush");
    assert!(suggestions.exists(), "seed visit");
    update(&mut ws, None, None, None, None, Some(false));
    assert!(
        !suggestions.exists(),
        "turning record_recent_folders off deletes the suggestions file"
    );
    let loaded = settings.load().expect("reload");
    assert!(!loaded.navigation.record_recent_folders);
    assert_eq!(loaded.navigation.folder_suggestions, Some(true));
}

#[test]
fn settings_turning_folder_suggestions_on_starts_fresh() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(
        dir.path(),
        "version = 1\n\n[navigation]\nrecord_recent_folders = true\nfolder_suggestions = false\n",
    );
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/projects"], VolumeKind::Local);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path(), true);
    let stale = text_path(&["stale"]);
    let mut snapshot = StoreSnapshot {
        instance: "stale-instance".to_owned(),
        epoch: 4,
        records: vec![VisitRecord {
            path: stale.clone(),
            visits: 3.0,
            last_visit: TODAY,
        }],
    };
    write_store(&suggestions, &mut snapshot, TODAY).expect("stale file");
    update(&mut ws, Some(true), None, None, None, None);
    match read_store(&suggestions, TODAY) {
        ReadStore::Ready(fresh) => {
            assert!(
                fresh.records.is_empty(),
                "off to on replaces leftover records, got {:?}",
                fresh.records
            );
            assert_ne!(fresh.instance, "stale-instance");
        }
        other => panic!("fresh store missing: {other:?}"),
    }
}

#[test]
fn settings_added_exclusion_purges_matching_records() {
    let matcher = compile_exclusions(&["/drop"], "/").expect("pattern");
    assert!(matcher.matches_suggestion(&text_path(&["drop"])));
    assert!(!matcher.matches_suggestion(&text_path(&["keep"])));

    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_navigation(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/keep", "/drop"], VolumeKind::Local);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(
        &mut ws,
        &suggestions,
        settings.path(),
        DEFAULT_FOLDER_SUGGESTIONS,
    );
    visit(&mut ws, "/keep");
    visit(&mut ws, "/drop");
    ws.flush_suggestions().expect("flush");
    update(
        &mut ws,
        None,
        None,
        None,
        Some(vec!["/drop".to_owned()]),
        None,
    );
    let left = displays(&suggestions);
    assert!(left.iter().any(|item| item.ends_with("keep")), "{left:?}");
    assert!(
        !left.iter().any(|item| item.ends_with("drop")),
        "completed purge removes the match: {left:?}"
    );
}

#[test]
fn settings_added_exclusion_stays_pending_while_the_store_lock_is_held() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_navigation(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/keep", "/drop"], VolumeKind::Local);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(
        &mut ws,
        &suggestions,
        settings.path(),
        DEFAULT_FOLDER_SUGGESTIONS,
    );
    visit(&mut ws, "/keep");
    visit(&mut ws, "/drop");
    ws.flush_suggestions().expect("flush");
    let before = displays(&suggestions);
    let lock = hold_store_lock(dir.path());
    update(
        &mut ws,
        None,
        None,
        None,
        Some(vec!["/drop".to_owned()]),
        None,
    );
    assert_eq!(
        displays(&suggestions),
        before,
        "a held lock leaves the file unchanged"
    );
    let live = ws.suggestions_live_displays_for_test();
    assert!(
        !live.iter().any(|item| item.ends_with("drop")),
        "pending purge still drops the live match: {live:?}"
    );
    assert!(
        live.iter().any(|item| item.ends_with("keep")),
        "the other live record stays: {live:?}"
    );
    drop(lock);
}

#[test]
fn settings_include_flags_apply_on_the_next_visit_without_reading_settings() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(
        dir.path(),
        &enabled_navigation("suggest_network_folders = false\n"),
    );
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/projects"], VolumeKind::Network);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(
        &mut ws,
        &suggestions,
        settings.path(),
        DEFAULT_FOLDER_SUGGESTIONS,
    );
    let after_attach = ws.suggestion_settings_loads_for_test();
    visit(&mut ws, "/projects");
    assert_eq!(
        ws.suggestion_settings_loads_for_test(),
        after_attach,
        "a visit must not load settings"
    );
    assert!(
        ws.suggestions_live_displays_for_test().is_empty(),
        "network visits stay out while the flag is off"
    );
    update(&mut ws, None, Some(true), None, None, None);
    let after_update = ws.suggestion_settings_loads_for_test();
    visit(&mut ws, "/projects");
    assert_eq!(
        ws.suggestion_settings_loads_for_test(),
        after_update,
        "the next visit reads the cached include flag"
    );
    let live = ws.suggestions_live_displays_for_test();
    assert!(
        live.iter().any(|item| item.ends_with("projects")),
        "the cached flag admits the next network visit: {live:?}"
    );
}

#[test]
fn settings_standalone_transition_deletes_when_suggestions_turn_off() {
    let dir = tempfile::tempdir().expect("dir");
    let suggestions = dir.path().join(FILE_NAME);
    let mut snapshot = StoreSnapshot {
        instance: "live".to_owned(),
        epoch: 2,
        records: vec![VisitRecord {
            path: text_path(&["keep"]),
            visits: 2.0,
            last_visit: TODAY,
        }],
    };
    write_store(&suggestions, &mut snapshot, TODAY).expect("seed store");
    let old = NavigationSettings {
        record_recent_folders: true,
        folder_suggestions: Some(true),
        suggest_network_folders: false,
        suggest_removable_folders: false,
        suggestion_exclusions: Vec::new(),
        project_places: true,
    };
    let new = NavigationSettings {
        folder_suggestions: Some(false),
        ..old.clone()
    };
    let report =
        apply_suggestion_settings_transition(&suggestions, &old, &new).expect("transition");
    assert_eq!(
        report.disabled,
        Some(SuggestionSettingsTransition::Deleted {})
    );
    assert!(
        !suggestions.exists(),
        "standalone off transition deletes the file"
    );
}

fn hold_store_lock(dir: &Path) -> std::fs::File {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE_NAME))
        .expect("lock file");
    file.try_lock().expect("lock is free to take");
    file
}

fn fix_workspace(enabled: bool) -> (tempfile::TempDir, SettingsStore, PathBuf, Workspace) {
    let dir = tempfile::tempdir().expect("dir");
    let body = enabled_navigation("").replace(
        "folder_suggestions = true",
        &format!("folder_suggestions = {enabled}"),
    );
    let settings = write_settings(dir.path(), &body);
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/keep", "/drop"], VolumeKind::Local);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(
        &mut ws,
        &suggestions,
        settings.path(),
        DEFAULT_FOLDER_SUGGESTIONS,
    );
    if enabled {
        visit(&mut ws, "/keep");
        visit(&mut ws, "/drop");
        ws.flush_suggestions().expect("seed visits");
    }
    (dir, settings, suggestions, ws)
}

fn fix_wire(result: Option<quickthorn_api::QueryResult>) -> serde_json::Value {
    serde_json::to_value(result.expect("suggestion settings outcome on the wire"))
        .expect("wire JSON")
}

#[test]
fn fix_disable_reports_deleted_through_dispatch() {
    let (_dir, settings, suggestions, mut ws) = fix_workspace(true);
    let result = update(&mut ws, Some(false), None, None, None, None);
    assert!(!suggestions.exists());
    assert_eq!(
        settings
            .load()
            .expect("reload")
            .navigation
            .folder_suggestions,
        Some(false)
    );
    assert_eq!(
        fix_wire(result),
        serde_json::json!({"SuggestionSettingsUpdated": {
            "disabled": {"kind": "deleted"}, "purge": null, "fresh": false
        }})
    );
}

#[test]
fn fix_disable_reports_remaining_directory_and_saves_off() {
    let (dir, settings, suggestions, mut ws) = fix_workspace(true);
    let remaining = dir.path().join("folder-suggestions.toml.123-456.tmp");
    std::fs::create_dir(&remaining).expect("temp sibling directory");
    let result = update(&mut ws, Some(false), None, None, None, None);
    assert!(!suggestions.exists());
    assert!(remaining.is_dir());
    assert_eq!(
        settings
            .load()
            .expect("reload")
            .navigation
            .folder_suggestions,
        Some(false)
    );
    assert!(ws.suggestions_live_displays_for_test().is_empty());
    assert_eq!(
        fix_wire(result),
        serde_json::json!({"SuggestionSettingsUpdated": {
            "disabled": {"kind": "remaining", "paths": [remaining.display().to_string()]}, "purge": null, "fresh": false
        }})
    );
}

#[test]
fn fix_exclusion_reports_completed_and_purges_file() {
    let (_dir, settings, suggestions, mut ws) = fix_workspace(true);
    let result = update(
        &mut ws,
        None,
        None,
        None,
        Some(vec!["/drop".to_owned()]),
        None,
    );
    let left = displays(&suggestions);
    assert_eq!(left.len(), 1);
    assert!(left[0].ends_with("keep"));
    assert_eq!(
        settings
            .load()
            .expect("reload")
            .navigation
            .suggestion_exclusions,
        vec!["/drop"]
    );
    assert_eq!(
        fix_wire(result),
        serde_json::json!({"SuggestionSettingsUpdated": {
            "disabled": null, "purge": "completed", "fresh": false
        }})
    );
}

#[test]
fn fix_exclusion_reports_pending_then_retries_purge() {
    let (dir, settings, suggestions, mut ws) = fix_workspace(true);
    let before = file_bytes(&suggestions);
    let lock = hold_store_lock(dir.path());
    let result = update(
        &mut ws,
        None,
        None,
        None,
        Some(vec!["/drop".to_owned()]),
        None,
    );
    assert_eq!(file_bytes(&suggestions), before);
    assert_eq!(
        settings
            .load()
            .expect("reload")
            .navigation
            .suggestion_exclusions,
        vec!["/drop"]
    );
    assert_eq!(
        fix_wire(result),
        serde_json::json!({"SuggestionSettingsUpdated": {
            "disabled": null, "purge": "pending", "fresh": false
        }})
    );
    drop(lock);
    ws.flush_suggestions().expect("retry purge");
    let left = displays(&suggestions);
    assert_eq!(left.len(), 1);
    assert!(left[0].ends_with("keep"));
}

#[test]
fn fix_enable_reports_fresh_and_replaces_stale_store() {
    let (_dir, _settings, suggestions, mut ws) = fix_workspace(false);
    let mut stale = StoreSnapshot {
        instance: "old-instance".to_owned(),
        epoch: 3,
        records: vec![VisitRecord {
            path: text_path(&["old"]),
            visits: 2.0,
            last_visit: TODAY,
        }],
    };
    write_store(&suggestions, &mut stale, TODAY).expect("stale store");
    let result = update(&mut ws, Some(true), None, None, None, None);
    let ReadStore::Ready(fresh) = read_store(&suggestions, TODAY) else {
        panic!("fresh store")
    };
    assert!(fresh.records.is_empty());
    assert_ne!(fresh.instance, stale.instance);
    assert_eq!(
        fix_wire(result),
        serde_json::json!({"SuggestionSettingsUpdated": {
            "disabled": null, "purge": null, "fresh": true
        }})
    );
}

#[test]
fn fix_enable_busy_is_typed_and_leaves_settings_and_old_file_unchanged() {
    let (dir, settings, suggestions, mut ws) = fix_workspace(false);
    let mut stale = StoreSnapshot {
        instance: "old-instance".to_owned(),
        epoch: 3,
        records: vec![VisitRecord {
            path: text_path(&["old"]),
            visits: 2.0,
            last_visit: TODAY,
        }],
    };
    write_store(&suggestions, &mut stale, TODAY).expect("stale store");
    let settings_before = file_bytes(settings.path());
    let store_before = file_bytes(&suggestions);
    let lock = hold_store_lock(dir.path());
    let error = try_update(&mut ws, Some(true), None, None, None, None).expect_err("busy enable");
    assert_eq!(
        error.kind,
        quickthorn_api::ApiErrorKind::SuggestionsLockBusy
    );
    assert_eq!(file_bytes(settings.path()), settings_before);
    assert_eq!(file_bytes(&suggestions), store_before);
    assert!(ws.suggestions_live_displays_for_test().is_empty());
    drop(lock);

    std::fs::remove_file(&suggestions).expect("remove stale fixture");
    let lock = hold_store_lock(dir.path());
    let error = try_update(&mut ws, Some(true), None, None, None, None).expect_err("busy enable");
    assert_eq!(
        error.kind,
        quickthorn_api::ApiErrorKind::SuggestionsLockBusy
    );
    assert_eq!(file_bytes(settings.path()), settings_before);
    assert!(
        !suggestions.exists(),
        "failed enable must not create a store"
    );
    drop(lock);
}

#[test]
fn fix_include_flags_report_changes_and_unchanged_updates_keep_none() {
    let (_dir, settings, suggestions, mut ws) = fix_workspace(true);
    let before = file_bytes(&suggestions);
    assert_eq!(update(&mut ws, None, None, None, None, None), None);
    let result = update(&mut ws, None, Some(true), Some(true), None, None);
    assert_eq!(
        fix_wire(result),
        serde_json::json!({"SuggestionSettingsUpdated": {
            "disabled": null, "purge": null, "fresh": false
        }})
    );
    let navigation = settings.load().expect("reload").navigation;
    assert!(navigation.suggest_network_folders);
    assert!(navigation.suggest_removable_folders);
    assert_eq!(file_bytes(&suggestions), before);
    assert_eq!(
        update(&mut ws, None, Some(true), Some(true), None, None),
        None
    );
}

fn fix_unreadable_settings_preserve_pending(recheck: bool) {
    use quickthorn_core::suggestions::{
        PollAction, SuggestionStoreError, SuggestionWriter, WriterParts, RECHECK_INTERVAL,
        WRITE_DEBOUNCE,
    };
    use quickthorn_testkit::TestClock;
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_navigation(""));
    let suggestions = dir.path().join(FILE_NAME);
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let stepped = Arc::clone(&clock);
    let mut writer = SuggestionWriter::open(
        suggestions.clone(),
        SettingsSuggestionsProbe::new(settings.path(), DEFAULT_FOLDER_SUGGESTIONS),
        WriterParts {
            clock: clock.clone(),
            day: Arc::new(FixedUtcDay(TODAY)),
            park: Arc::new(move |slice| stepped.advance(slice)),
        },
    )
    .expect("writer");
    if recheck {
        clock.advance(RECHECK_INTERVAL - Duration::from_secs(1));
    }
    let pending = text_path(&["pending"]);
    writer.record_visit(pending.clone()).expect("visit");
    std::fs::write(settings.path(), "[navigation\nmalformed").expect("bad settings");
    clock.advance(if recheck {
        Duration::from_secs(1)
    } else {
        WRITE_DEBOUNCE
    });
    let report = writer.poll();
    assert!(
        matches!(
            report.action,
            PollAction::Deferred(SuggestionStoreError::Io { .. })
        ),
        "{report:?}"
    );
    assert_eq!(writer.pending_count(), 1);
    assert!(writer.pending_contains(&pending));
    assert_eq!(writer.records()[0].path, pending);
    assert!(writer.is_recording());
    assert!(!suggestions.exists());
    std::fs::write(settings.path(), enabled_navigation("")).expect("valid settings again");
    clock.advance(WRITE_DEBOUNCE);
    let report = writer.poll();
    assert!(matches!(report.action, PollAction::Wrote(_)), "{report:?}");
    assert_eq!(writer.pending_count(), 0);
    let ReadStore::Ready(saved) = read_store(&suggestions, TODAY) else {
        panic!("saved visits")
    };
    assert_eq!(saved.records.len(), 1);
    assert_eq!(saved.records[0].path, pending);
    assert_eq!(saved.records[0].visits, 1.0);
}

#[test]
fn fix_unreadable_settings_due_write_keeps_pending_until_retry() {
    fix_unreadable_settings_preserve_pending(false);
}

#[test]
fn fix_unreadable_settings_recheck_keeps_pending_until_retry() {
    fix_unreadable_settings_preserve_pending(true);
}

#[test]
fn fix_production_probe_reads_settings_and_fixed_default_is_explicit() {
    use quickthorn_core::suggestions::{
        fixed_default_suggestions_probe, production_suggestions_probe, SuggestionSettingsProbe,
    };
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(
        dir.path(),
        &enabled_navigation("suggest_network_folders = true\nsuggest_removable_folders = true\n"),
    );
    let production = production_suggestions_probe(SettingsStore::at(settings.path()));
    assert!(production.suggestions_effective().expect("settings"));
    assert!(production.include_network());
    assert!(production.include_removable());
    std::fs::write(
        settings.path(),
        enabled_navigation("").replace("folder_suggestions = true", "folder_suggestions = false"),
    )
    .expect("switch off on disk");
    assert!(!production.suggestions_effective().expect("re-read"));
    assert!(!production.include_network());
    assert!(!production.include_removable());
    let fixed = fixed_default_suggestions_probe(true);
    assert_eq!(
        fixed.suggestions_effective().expect("fixed"),
        DEFAULT_FOLDER_SUGGESTIONS
    );
    assert!(!fixed.include_network());
    assert!(!fixed.include_removable());
}
