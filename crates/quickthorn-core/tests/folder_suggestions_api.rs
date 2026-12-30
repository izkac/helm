//! Task 6.2: folder-suggestion query and commands through dispatch.
#![allow(clippy::expect_used, clippy::panic)]

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{
    ApiErrorKind, Command, FavoritePathSegment, FavoriteTarget, FolderSearchArgs, FolderSearchMode,
    FolderSearchSource, FolderSuggestionsStatus, ForgetSuggestionOutcome, Query, QueryResult,
};
use quickthorn_core::suggestions::{
    cmp_rank, exclusion_pattern, read_store, round_visits, score, write_store, FixedUtcDay,
    ReadStore, SettingsSuggestionsProbe, StoreSnapshot, SuggestionDay, SuggestionPath,
    SuggestionRoots, SuggestionTimings, VisitRecord, CORRUPT_FILE_NAME, FILE_NAME, LOCK_FILE_NAME,
    MAX_EXCLUSION_PATTERNS, MAX_OBSERVATION_WINDOW, STORE_INACTIVE_REASON, VISIT_ROUNDING,
};
use quickthorn_core::{
    build_registry, default_keymap, favorite_target_display, handle_command, handle_query, Keymap,
    Registry, SettingsStore, Workspace,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, VolumeKind,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

const TODAY: i64 = 20_000;
const OFF_REASON: &str = "suggestions are turned off";

struct FixedDrives(Vec<DriveEntry>);

impl DriveProbe for FixedDrives {
    fn probe(&self) -> DriveSnapshot {
        DriveSnapshot {
            entries: self.0.clone(),
            errors: Vec::new(),
        }
    }
}

fn registry() -> (Registry<Workspace>, Keymap) {
    (
        build_registry().expect("registry"),
        default_keymap().expect("keymap"),
    )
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

fn drive(root: &str) -> DriveEntry {
    DriveEntry {
        root: volume_root(root),
        label: root.to_owned(),
        kind: VolumeKind::Local,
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

fn target_of(suggestion: &SuggestionPath) -> FavoriteTarget {
    let SuggestionPath::Local { segments } = suggestion;
    FavoriteTarget::Local {
        segments: segments.clone(),
    }
}

fn suggestion_of(target: &FavoriteTarget) -> SuggestionPath {
    let FavoriteTarget::Local { segments } = target else {
        panic!("suggestion identity is a local folder");
    };
    SuggestionPath::Local {
        segments: segments.clone(),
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

fn open_ws(dirs: &[&str]) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), local_tree(dirs));
    Workspace::new_with_drives(
        mounts,
        path("/"),
        path("/"),
        DriveCache::new(Box::new(FixedDrives(vec![drive("/")]))),
    )
    .expect("workspace")
}

fn write_settings(dir: &Path, body: &str) -> SettingsStore {
    let settings = dir.join("settings.toml");
    std::fs::write(&settings, body).expect("seed settings");
    SettingsStore::at(settings)
}

fn enabled_settings(extra: &str) -> String {
    format!(
        "version = 1\n\n[navigation]\nrecord_recent_folders = true\nfolder_suggestions = true\n{extra}"
    )
}

fn disabled_settings() -> String {
    "version = 1\n\n[navigation]\nrecord_recent_folders = true\nfolder_suggestions = false\n"
        .to_owned()
}

fn attach(ws: &mut Workspace, suggestions: &Path, settings: &Path) {
    ws.attach_suggestions_store(
        suggestions.to_path_buf(),
        quickthorn_core::suggestions::SuggestionsAttachOptions {
            probe: SettingsSuggestionsProbe::new(settings, false),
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

#[test]
fn fix_pending_delete_publishes_retained_paths_without_rechecking_disk() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &disabled_settings());
    let suggestions = dir.path().join(FILE_NAME);
    let remaining = dir.path().join(format!("{FILE_NAME}.123-1.tmp"));
    std::fs::create_dir(&remaining).expect("temp sibling directory");
    let mut ws = open_ws(&["/alpha"]);
    assert_eq!(ws.suggestion_pending_deletion(), None);

    attach(&mut ws, &suggestions, settings.path());
    assert!(remaining.is_dir(), "cleanup must never delete directories");
    assert_eq!(
        ws.suggestion_pending_deletion(),
        Some(vec![remaining.clone()])
    );
    std::fs::remove_dir(&remaining).expect("repair deletion blocker");
    assert_eq!(ws.suggestion_pending_deletion(), Some(vec![remaining]));

    attach(&mut ws, &suggestions, settings.path());
    assert_eq!(ws.suggestion_pending_deletion(), None);
}

#[test]
fn fix_pending_delete_settings_transition_publishes_remaining_paths() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/alpha"]);
    attach(&mut ws, &suggestions, settings.path());
    assert_eq!(ws.suggestion_pending_deletion(), None);
    let remaining = dir.path().join(format!("{FILE_NAME}.123-1.tmp"));
    std::fs::create_dir(&remaining).expect("temp sibling directory");
    let old = settings.load().expect("settings").navigation;
    let mut off = old.clone();
    off.folder_suggestions = Some(false);
    ws.apply_suggestion_settings(&old, &off).expect("disable");
    assert_eq!(ws.suggestion_pending_deletion(), Some(vec![remaining]));
}

fn seed_store(path: &Path, epoch: u64, records: Vec<VisitRecord>) {
    let mut snapshot = StoreSnapshot {
        instance: "api-seed".to_owned(),
        epoch,
        records,
    };
    write_store(path, &mut snapshot, TODAY).expect("seed store");
}

fn ready(path: &Path) -> StoreSnapshot {
    match read_store(path, TODAY) {
        ReadStore::Ready(snapshot) => snapshot,
        other => panic!("store {} did not load: {other:?}", path.display()),
    }
}

fn file_bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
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

fn observe(ws: &mut Workspace, offset: u64, len: u32) -> quickthorn_api::FolderSuggestionsWindow {
    let (registry, keymap) = registry();
    let result = handle_query(
        Some(ws),
        &registry,
        &keymap,
        Query::FolderSuggestions { offset, len },
    )
    .expect("observation");
    let QueryResult::FolderSuggestions(page) = result else {
        panic!("folder suggestions result");
    };
    page
}

fn execute(
    ws: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire command");
    let (registry, _) = registry();
    handle_command(ws, &registry, command)
}

fn forget(
    ws: &mut Workspace,
    target: &FavoriteTarget,
    exclude: bool,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let mut args = json!({ "path": target });
    if exclude {
        args["exclude"] = json!(true);
    }
    execute(ws, "folders.forget_suggestion", args)
}

fn decimal_text(value: f64) -> String {
    let rounded = round_visits(value).expect("visit value rounds");
    let steps = (rounded / VISIT_ROUNDING).round() as i64;
    let scale = (1.0 / VISIT_ROUNDING).round() as i64;
    let whole = steps.div_euclid(scale);
    let frac = steps.rem_euclid(scale) as u64;
    let width = scale.ilog10() as usize;
    format!("{whole}.{frac:0width$}")
}

fn date_text(day: i64) -> String {
    let date = SuggestionDay::from_utc_day(day).expect("calendar day");
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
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

fn folder_rows(
    ws: &mut Workspace,
    source: FolderSearchSource,
) -> Vec<quickthorn_api::FolderSearchRow> {
    let (registry, keymap) = registry();
    let result = handle_query(
        Some(ws),
        &registry,
        &keymap,
        Query::FolderSearch {
            query: FolderSearchArgs {
                context: None,
                alias_len: 20,
                mode: FolderSearchMode::Browse,
                generation: 0,
                text: String::new(),
                source,
                offset: 0,
                len: 50,
                expected_revision: None,
                outline: false,
            },
        },
    )
    .expect("folder query");
    let QueryResult::FolderSearch(window) = result else {
        panic!("folder search result");
    };
    window.rows
}

fn command_rows(
    ws: Option<&mut Workspace>,
    query: Option<&str>,
) -> Vec<quickthorn_api::CommandInfo> {
    let (registry, keymap) = registry();
    let result = handle_query(
        ws,
        &registry,
        &keymap,
        Query::Commands {
            query: query.map(str::to_owned),
        },
    )
    .expect("command list");
    let QueryResult::Commands(commands) = result else {
        panic!("commands result");
    };
    commands
}

fn command_named<'a>(
    commands: &'a [quickthorn_api::CommandInfo],
    id: &str,
) -> &'a quickthorn_api::CommandInfo {
    commands
        .iter()
        .find(|command| command.id == id)
        .unwrap_or_else(|| panic!("{id} is listed"))
}

fn ranked_records() -> Vec<VisitRecord> {
    // Same visit count on strong and mid, so a visits-only sort cannot
    // choose the winner. Path order is mid, strong, weak — not rank order.
    vec![
        VisitRecord {
            path: text_path(&["weak"]),
            visits: 1.0,
            last_visit: TODAY - 28,
        },
        VisitRecord {
            path: text_path(&["mid"]),
            visits: 4.0,
            last_visit: TODAY - 14,
        },
        VisitRecord {
            path: text_path(&["strong"]),
            visits: 4.0,
            last_visit: TODAY,
        },
    ]
}

fn assert_ranked_page(page: &quickthorn_api::FolderSuggestionsWindow, expected: &[VisitRecord]) {
    assert_eq!(page.records.len(), expected.len());
    for (row, record) in page.records.iter().zip(expected) {
        let target = target_of(&record.path);
        assert_eq!(row.target, target);
        assert_eq!(row.display_path, favorite_target_display(&target));
        assert_eq!(row.visits.0, decimal_text(record.visits));
        assert_eq!(row.last_visit, date_text(record.last_visit));
        let scored = score(record.visits, record.last_visit, TODAY).expect("score");
        assert_eq!(row.score.0, decimal_text(scored));
    }
}

#[test]
fn api_observation_reports_not_attached_without_a_store() {
    let mut ws = open_ws(&["/projects"]);
    let page = observe(&mut ws, 0, 50);
    assert_eq!(page.status, FolderSuggestionsStatus::NotAttached {});
    assert!(page.records.is_empty());
    assert_eq!(page.total, 0);
    assert!(!page.more);
    assert_eq!(page.epoch, 0);
}

#[test]
fn api_observation_reports_disabled_by_setting() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &disabled_settings());
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/projects"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let loads = ws.suggestion_settings_loads_for_test();
    let page = observe(&mut ws, 0, 50);
    assert_eq!(
        ws.suggestion_settings_loads_for_test(),
        loads,
        "the observation must not read settings"
    );
    assert_eq!(page.status, FolderSuggestionsStatus::DisabledBySetting {});
    assert_ne!(page.status, FolderSuggestionsStatus::Enabled {});
    assert!(page.records.is_empty());
}

#[test]
fn api_observation_reports_inactive_newer_version() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let original = b"version = 2\ninstance = \"future\"\nepoch = 9\nextra = true\n".to_vec();
    std::fs::write(&suggestions, &original).expect("newer store");
    let mut ws = open_ws(&["/projects"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let page = observe(&mut ws, 0, 50);
    assert_eq!(
        page.status,
        FolderSuggestionsStatus::InactiveNewerVersion {}
    );
    assert_ne!(page.status, FolderSuggestionsStatus::Enabled {});
    assert!(page.records.is_empty());
    assert_eq!(file_bytes(&suggestions), original);

    let forgotten = forget(
        &mut ws,
        &FavoriteTarget::Local {
            segments: vec![FavoritePathSegment::Text {
                value: "projects".into(),
            }],
        },
        false,
    )
    .expect_err("an inactive store refuses Forget");
    assert_eq!(forgotten.kind, ApiErrorKind::SuggestionsStoreInactive);
    assert_eq!(file_bytes(&suggestions), original);
}

#[test]
fn api_observation_reports_recovered_corruption_and_backup() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let corrupt = b"this is not a suggestions file {{{";
    std::fs::write(&suggestions, corrupt).expect("corrupt store");
    let mut ws = open_ws(&["/projects"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let backup = dir.path().join(CORRUPT_FILE_NAME);
    let page = observe(&mut ws, 0, 50);
    assert_eq!(
        page.status,
        FolderSuggestionsStatus::RecoveredFromCorruption {
            backup: backup.display().to_string(),
        }
    );
    assert_eq!(file_bytes(&backup), corrupt);
}

#[test]
fn api_observation_ranks_scores_and_pages() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let epoch = 7_u64;
    seed_store(&suggestions, epoch, ranked_records());
    let stored = ready(&suggestions);
    let mut expected = stored.records.clone();
    expected.sort_by(|left, right| cmp_rank(left, right, TODAY));
    let scores: Vec<_> = expected
        .iter()
        .map(|record| score(record.visits, record.last_visit, TODAY).expect("score"))
        .collect();
    assert!(
        scores[0] > scores[1] && scores[1] > scores[2],
        "the fixture must rank strong, then mid, then weak"
    );
    let rank_order: Vec<_> = expected
        .iter()
        .map(|record| target_of(&record.path))
        .collect();
    let mut by_name = expected.clone();
    by_name.sort_by(|left, right| {
        favorite_target_display(&target_of(&left.path))
            .cmp(&favorite_target_display(&target_of(&right.path)))
    });
    let name_order: Vec<_> = by_name
        .iter()
        .map(|record| target_of(&record.path))
        .collect();
    assert_ne!(
        rank_order, name_order,
        "rank order must differ from path order"
    );

    let mut ws = open_ws(&["/strong", "/mid", "/weak"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let loads = ws.suggestion_settings_loads_for_test();
    let full = observe(&mut ws, 0, MAX_OBSERVATION_WINDOW);
    assert_eq!(full.status, FolderSuggestionsStatus::Enabled {});
    assert_eq!(full.epoch, epoch);
    assert_eq!(full.total, expected.len() as u64);
    assert!(!full.more);
    assert!(full.records.len() <= usize::try_from(MAX_OBSERVATION_WINDOW).expect("max"));
    assert_ranked_page(&full, &expected);
    let decayed = full
        .records
        .iter()
        .find(|row| row.display_path.contains("mid"))
        .expect("mid is on the page");
    assert_ne!(
        decayed.score.0, decayed.visits.0,
        "a decayed score is not the stored visit count"
    );

    let first = observe(&mut ws, 0, 1);
    assert_eq!(first.total, expected.len() as u64);
    assert!(first.more);
    assert_ranked_page(&first, &expected[..1]);
    let middle = observe(&mut ws, 1, 1);
    assert!(middle.more);
    assert_ranked_page(&middle, &expected[1..2]);
    let last = observe(&mut ws, 2, 1);
    assert!(!last.more);
    assert_eq!(last.total, expected.len() as u64);
    assert_ranked_page(&last, &expected[2..]);

    let lock = hold_store_lock(dir.path());
    let during_lock = observe(&mut ws, 0, 50);
    assert_eq!(during_lock, full);
    drop(lock);
    assert_eq!(
        ws.suggestion_settings_loads_for_test(),
        loads,
        "paging must not read settings"
    );

    let rows = folder_rows(&mut ws, FolderSearchSource::Suggested);
    for row in &full.records {
        let found = rows
            .iter()
            .find(|candidate| candidate.target == row.target)
            .expect("suggested row");
        assert_eq!(found.id, row.id);
        assert!(found.suggested);
    }
}

#[test]
fn api_observation_rejects_an_oversized_window_and_requires_a_workspace() {
    let (registry, keymap) = registry();
    let missing = handle_query(
        None,
        &registry,
        &keymap,
        Query::FolderSuggestions { offset: 0, len: 50 },
    )
    .expect_err("the observation needs a workspace");
    assert_eq!(missing.kind, ApiErrorKind::NoWorkspace);

    let mut ws = open_ws(&["/projects"]);
    let requested = MAX_OBSERVATION_WINDOW + 1;
    let oversized = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::FolderSuggestions {
            offset: 0,
            len: requested,
        },
    )
    .expect_err("one past the maximum is refused");
    assert_eq!(
        oversized.kind,
        ApiErrorKind::WindowLenExceeded {
            requested,
            max: MAX_OBSERVATION_WINDOW,
        }
    );
}

#[test]
fn api_forget_unknown_folder_is_not_present_and_keeps_the_epoch() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let epoch = 5_u64;
    seed_store(
        &suggestions,
        epoch,
        vec![VisitRecord {
            path: text_path(&["present"]),
            visits: 2.0,
            last_visit: TODAY,
        }],
    );
    let before = file_bytes(&suggestions);
    let mut ws = open_ws(&["/present", "/missing"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let page = observe(&mut ws, 0, 50);
    assert_eq!(page.epoch, epoch);

    let outcome = forget(
        &mut ws,
        &FavoriteTarget::Local {
            segments: vec![FavoritePathSegment::Text {
                value: "missing".into(),
            }],
        },
        false,
    )
    .expect("unknown folder is not an error");
    assert_eq!(
        outcome,
        Some(QueryResult::ForgetSuggestion(
            ForgetSuggestionOutcome::NotPresent
        ))
    );
    let after = observe(&mut ws, 0, 50);
    assert_eq!(after.epoch, page.epoch);
    assert_eq!(after.records, page.records);
    assert_eq!(file_bytes(&suggestions), before);
}

#[test]
fn api_forget_removes_the_folder_from_observation_query_recents_and_file() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/alpha", "/beta"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    visit(&mut ws, "/alpha");
    visit(&mut ws, "/beta");
    ws.flush_suggestions().expect("flush");

    let before = observe(&mut ws, 0, 50);
    let alpha = before
        .records
        .iter()
        .find(|row| row.display_path.contains("alpha"))
        .expect("alpha is suggested")
        .clone();
    let beta = before
        .records
        .iter()
        .find(|row| row.display_path.contains("beta"))
        .expect("beta is suggested")
        .clone();
    assert_ne!(alpha.target, beta.target);
    assert!(folder_rows(&mut ws, FolderSearchSource::Suggested)
        .iter()
        .any(|row| row.target == alpha.target && row.suggested));
    assert!(folder_rows(&mut ws, FolderSearchSource::Recent)
        .iter()
        .any(|row| row.target == alpha.target && row.recent));
    assert!(ready(&suggestions)
        .records
        .iter()
        .any(|record| target_of(&record.path) == alpha.target));

    let outcome = forget(&mut ws, &alpha.target, false).expect("forget");
    assert_eq!(
        outcome,
        Some(QueryResult::ForgetSuggestion(
            ForgetSuggestionOutcome::Forgotten
        ))
    );
    let after = observe(&mut ws, 0, 50);
    assert!(after.epoch > before.epoch);
    assert!(after.records.iter().all(|row| row.target != alpha.target));
    assert!(after.records.iter().any(|row| row.target == beta.target));
    assert!(folder_rows(&mut ws, FolderSearchSource::Suggested)
        .iter()
        .all(|row| row.target != alpha.target));
    assert!(folder_rows(&mut ws, FolderSearchSource::Recent)
        .iter()
        .all(|row| row.target != alpha.target));
    let stored = ready(&suggestions);
    assert!(stored
        .records
        .iter()
        .all(|record| target_of(&record.path) != alpha.target));
    assert!(stored
        .records
        .iter()
        .any(|record| target_of(&record.path) == beta.target));
}

#[test]
fn api_forget_exclude_saves_the_pattern() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/alpha"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    visit(&mut ws, "/alpha");
    ws.flush_suggestions().expect("flush");
    let page = observe(&mut ws, 0, 50);
    let alpha = page
        .records
        .iter()
        .find(|row| row.display_path.contains("alpha"))
        .expect("alpha is suggested")
        .clone();
    let pattern = exclusion_pattern(&suggestion_of(&alpha.target)).expect("pattern");

    let outcome = forget(&mut ws, &alpha.target, true).expect("forget and exclude");
    assert_eq!(
        outcome,
        Some(QueryResult::ForgetSuggestion(
            ForgetSuggestionOutcome::ForgottenAndExcluded
        ))
    );
    let loaded = SettingsStore::at(settings.path())
        .load()
        .expect("fresh settings");
    assert!(
        loaded
            .navigation
            .suggestion_exclusions
            .iter()
            .any(|saved| saved == &pattern),
        "exclusions {:?} must contain {pattern}",
        loaded.navigation.suggestion_exclusions
    );
    assert!(observe(&mut ws, 0, 50)
        .records
        .iter()
        .all(|row| row.target != alpha.target));
}

#[test]
fn api_forget_exclude_at_the_pattern_limit_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let patterns: Vec<String> = (0..MAX_EXCLUSION_PATTERNS)
        .map(|index| format!("/kept/{index}"))
        .collect();
    let list = patterns
        .iter()
        .map(|pattern| format!("  {pattern:?},"))
        .collect::<Vec<_>>()
        .join("\n");
    let settings = write_settings(
        dir.path(),
        &enabled_settings(&format!("suggestion_exclusions = [\n{list}\n]\n")),
    );
    let suggestions = dir.path().join(FILE_NAME);
    seed_store(
        &suggestions,
        3,
        vec![VisitRecord {
            path: text_path(&["alpha"]),
            visits: 3.0,
            last_visit: TODAY,
        }],
    );
    let store_before = file_bytes(&suggestions);
    let settings_before = file_bytes(settings.path());
    let mut ws = open_ws(&["/alpha"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let page = observe(&mut ws, 0, 50);
    assert_eq!(page.status, FolderSuggestionsStatus::Enabled {});
    let alpha = page.records.first().expect("seeded row").clone();

    let refused = forget(&mut ws, &alpha.target, true).expect_err("the list is full");
    assert_eq!(
        refused.kind,
        ApiErrorKind::SuggestionsExclusionLimit {
            max: u32::try_from(MAX_EXCLUSION_PATTERNS).expect("cap"),
        }
    );
    assert_eq!(file_bytes(&suggestions), store_before);
    assert_eq!(file_bytes(settings.path()), settings_before);
    let after = observe(&mut ws, 0, 50);
    assert_eq!(after.epoch, page.epoch);
    assert_eq!(after.records, page.records);
}

#[test]
fn api_forget_rejects_a_non_local_path() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    seed_store(
        &suggestions,
        1,
        vec![VisitRecord {
            path: text_path(&["alpha"]),
            visits: 1.0,
            last_visit: TODAY,
        }],
    );
    let before = file_bytes(&suggestions);
    let settings_before = file_bytes(settings.path());
    let mut ws = open_ws(&["/alpha"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let page = observe(&mut ws, 0, 50);

    let refused = forget(
        &mut ws,
        &FavoriteTarget::SavedConnection {
            connection_id: "nas".into(),
            relative_path: "docs".into(),
        },
        true,
    )
    .expect_err("a remote path is not a suggestion");
    assert_eq!(refused.kind, ApiErrorKind::SuggestionsInvalidPath);
    assert_eq!(file_bytes(&suggestions), before);
    assert_eq!(file_bytes(settings.path()), settings_before);
    assert_eq!(observe(&mut ws, 0, 50).records, page.records);
}

#[test]
fn api_clear_reports_removed_and_a_held_lock_keeps_both_copies() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let seeded = vec![
        VisitRecord {
            path: text_path(&["alpha"]),
            visits: 2.0,
            last_visit: TODAY,
        },
        VisitRecord {
            path: text_path(&["beta"]),
            visits: 1.0,
            last_visit: TODAY,
        },
    ];
    let seeded_len = seeded.len() as u64;
    seed_store(&suggestions, 4, seeded);
    let mut ws = open_ws(&["/alpha", "/beta"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let before = observe(&mut ws, 0, 50);
    assert_eq!(before.total, seeded_len);
    let store_before = file_bytes(&suggestions);

    let lock = hold_store_lock(dir.path());
    let busy =
        execute(&mut ws, "folders.clear_suggestions", json!({})).expect_err("a held lock is busy");
    assert_eq!(busy.kind, ApiErrorKind::SuggestionsLockBusy);
    assert_eq!(file_bytes(&suggestions), store_before);
    assert_eq!(observe(&mut ws, 0, 50).records, before.records);
    drop(lock);

    let cleared = execute(&mut ws, "folders.clear_suggestions", json!({})).expect("clear");
    assert_eq!(
        cleared,
        Some(QueryResult::ClearSuggestions(
            quickthorn_api::ClearSuggestionsOutcome {
                removed: before.total
            }
        ))
    );
    let after = observe(&mut ws, 0, 50);
    assert!(after.records.is_empty());
    assert_eq!(after.total, 0);
    assert!(after.epoch > before.epoch);
    assert!(ready(&suggestions).records.is_empty());
}

#[test]
fn api_availability_follows_the_store_and_the_setting() {
    let on_dir = tempfile::tempdir().expect("dir");
    let on_settings = write_settings(on_dir.path(), &enabled_settings(""));
    let mut on = open_ws(&["/projects"]);
    on.set_settings_store(SettingsStore::at(on_settings.path()));
    attach(&mut on, &on_dir.path().join(FILE_NAME), on_settings.path());
    let on_rows = command_rows(Some(&mut on), Some("forget"));
    for id in ["folders.forget_suggestion", "folders.clear_suggestions"] {
        let listed = command_named(&on_rows, id);
        assert_eq!(listed.unavailable_reason, None, "{id} is available");
        assert!(listed.bindings.is_empty(), "{id} has no binding");
    }

    let off_dir = tempfile::tempdir().expect("dir");
    let off_settings = write_settings(off_dir.path(), &disabled_settings());
    let mut off = open_ws(&["/projects"]);
    off.set_settings_store(SettingsStore::at(off_settings.path()));
    attach(
        &mut off,
        &off_dir.path().join(FILE_NAME),
        off_settings.path(),
    );
    let off_forget = command_rows(Some(&mut off), Some("forget"));
    let forget = command_named(&off_forget, "folders.forget_suggestion");
    assert_eq!(forget.unavailable_reason.as_deref(), Some(OFF_REASON));
    let off_clear = command_rows(Some(&mut off), Some("clear"));
    let clear = command_named(&off_clear, "folders.clear_suggestions");
    assert_eq!(clear.unavailable_reason.as_deref(), Some(OFF_REASON));

    let mut detached = open_ws(&["/projects"]);
    let detached_rows = command_rows(Some(&mut detached), None);
    for id in ["folders.forget_suggestion", "folders.clear_suggestions"] {
        let listed = command_named(&detached_rows, id);
        assert_eq!(
            listed.unavailable_reason.as_deref(),
            Some(STORE_INACTIVE_REASON)
        );
        assert!(
            STORE_INACTIVE_REASON.contains("store is inactive"),
            "{STORE_INACTIVE_REASON}"
        );
    }
}

#[test]
fn api_suggestion_commands_have_no_default_binding() {
    let mut ws = open_ws(&["/projects"]);
    let listed = command_rows(Some(&mut ws), None);
    for id in ["folders.forget_suggestion", "folders.clear_suggestions"] {
        let command = command_named(&listed, id);
        assert!(
            command.bindings.is_empty(),
            "{id} bindings: {:?}",
            command.bindings
        );
    }
}

fn atomic_update_settings(
    ws: &mut Workspace,
    update: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let command =
        serde_json::from_value(json!({ "UpdateSettings": update })).expect("settings command");
    let (registry, _) = registry();
    handle_command(ws, &registry, command)
}

#[test]
fn atomic_forget_exclude_failed_settings_save_preserves_state_then_retries() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/alpha", "/beta"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    visit(&mut ws, "/alpha");
    ws.flush_suggestions().expect("seed visit");
    visit(&mut ws, "/beta");
    visit(&mut ws, "/alpha");
    let before = observe(&mut ws, 0, 50);
    let alpha = before
        .records
        .iter()
        .find(|row| row.display_path.contains("alpha"))
        .expect("alpha")
        .target
        .clone();
    let recent_before = folder_rows(&mut ws, FolderSearchSource::Recent);
    assert!(recent_before.iter().any(|row| row.target == alpha));
    let settings_before = file_bytes(settings.path());
    let store_before = file_bytes(&suggestions);
    let blocker = dir.path().join("settings.toml.tmp");
    std::fs::create_dir(&blocker).expect("block settings save");

    let error = forget(&mut ws, &alpha, true).expect_err("settings save must fail");
    assert_eq!(error.kind, ApiErrorKind::SettingsIo);
    assert_eq!(file_bytes(settings.path()), settings_before);
    assert_eq!(file_bytes(&suggestions), store_before);
    assert_eq!(observe(&mut ws, 0, 50), before);
    assert_eq!(
        folder_rows(&mut ws, FolderSearchSource::Recent),
        recent_before
    );

    std::fs::remove_dir(&blocker).expect("repair settings save");
    assert_eq!(
        forget(&mut ws, &alpha, true).expect("retry"),
        Some(QueryResult::ForgetSuggestion(
            ForgetSuggestionOutcome::ForgottenAndExcluded
        ))
    );
    let pattern = exclusion_pattern(&suggestion_of(&alpha)).expect("pattern");
    assert!(settings
        .load()
        .expect("saved settings")
        .navigation
        .suggestion_exclusions
        .contains(&pattern));
    assert!(observe(&mut ws, 0, 50)
        .records
        .iter()
        .all(|row| row.target != alpha));
    assert!(folder_rows(&mut ws, FolderSearchSource::Recent)
        .iter()
        .all(|row| row.target != alpha));
    ws.flush_suggestions().expect("no pending resurrection");
    let stored = ready(&suggestions);
    assert!(stored.epoch > before.epoch);
    assert!(stored
        .records
        .iter()
        .all(|row| target_of(&row.path) != alpha));
    assert!(stored
        .records
        .iter()
        .any(|row| target_of(&row.path) != alpha));
}

#[test]
fn atomic_enable_failed_settings_save_restores_disabled_writer() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &disabled_settings());
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/alpha"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let settings_before = file_bytes(settings.path());
    std::fs::create_dir(dir.path().join("settings.toml.tmp")).expect("block settings save");

    let error = atomic_update_settings(&mut ws, json!({"folder_suggestions": true}))
        .expect_err("settings save must fail");
    assert_eq!(error.kind, ApiErrorKind::SettingsIo);
    assert_eq!(file_bytes(settings.path()), settings_before);
    assert_eq!(
        observe(&mut ws, 0, 50).status,
        FolderSuggestionsStatus::DisabledBySetting {}
    );
    visit(&mut ws, "/alpha");
    assert!(
        observe(&mut ws, 0, 50).records.is_empty(),
        "writer must already be off before flush"
    );
    ws.flush_suggestions().expect("flush disabled writer");
    assert!(!suggestions.exists() || ready(&suggestions).records.is_empty());
}

#[test]
fn atomic_forget_absent_folder_still_saves_exclusion_without_epoch_change() {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/alpha"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    let target = target_of(&text_path(&["alpha"]));
    let before = observe(&mut ws, 0, 50);
    assert_eq!(
        forget(&mut ws, &target, true).expect("exclude absent folder"),
        Some(QueryResult::ForgetSuggestion(
            ForgetSuggestionOutcome::NotPresent
        ))
    );
    let pattern = exclusion_pattern(&suggestion_of(&target)).expect("pattern");
    assert!(settings
        .load()
        .expect("saved settings")
        .navigation
        .suggestion_exclusions
        .contains(&pattern));
    assert_eq!(observe(&mut ws, 0, 50).epoch, before.epoch);
    assert!(!suggestions.exists());
}

#[test]
fn atomic_forget_exclude_reports_exclusion_when_purge_is_pending() {
    let (dir, settings, suggestions, mut ws, before) = atomic_purge_fixture();
    let alpha = before
        .records
        .iter()
        .find(|row| row.display_path.contains("alpha"))
        .expect("alpha")
        .target
        .clone();
    let store_before = file_bytes(&suggestions);
    let lock = hold_store_lock(dir.path());
    assert_eq!(
        forget(&mut ws, &alpha, true).expect("exclusion saved despite busy purge"),
        Some(QueryResult::ForgetSuggestion(
            ForgetSuggestionOutcome::ForgottenAndExcludedPurgePending
        ))
    );
    let pattern = exclusion_pattern(&suggestion_of(&alpha)).expect("pattern");
    assert!(settings
        .load()
        .expect("saved settings")
        .navigation
        .suggestion_exclusions
        .contains(&pattern));
    assert!(observe(&mut ws, 0, 50)
        .records
        .iter()
        .all(|row| row.target != alpha));
    assert!(folder_rows(&mut ws, FolderSearchSource::Recent)
        .iter()
        .all(|row| row.target != alpha));
    assert_eq!(
        file_bytes(&suggestions),
        store_before,
        "pending means the disk has not changed"
    );
    drop(lock);
    atomic_assert_purge_retries(&mut ws, &suggestions, &before);
}

fn atomic_purge_fixture() -> (
    tempfile::TempDir,
    SettingsStore,
    PathBuf,
    Workspace,
    quickthorn_api::FolderSuggestionsWindow,
) {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let suggestions = dir.path().join(FILE_NAME);
    let mut ws = open_ws(&["/alpha", "/beta"]);
    ws.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut ws, &suggestions, settings.path());
    visit(&mut ws, "/alpha");
    visit(&mut ws, "/beta");
    ws.flush_suggestions().expect("seed visits");
    let before = observe(&mut ws, 0, 50);
    (dir, settings, suggestions, ws, before)
}

fn atomic_assert_pending_exclusion(
    ws: &mut Workspace,
    settings: &SettingsStore,
    before: &quickthorn_api::FolderSuggestionsWindow,
) {
    let alpha = before
        .records
        .iter()
        .find(|row| row.display_path.contains("alpha"))
        .expect("alpha")
        .target
        .clone();
    let pattern = exclusion_pattern(&suggestion_of(&alpha)).expect("pattern");
    let result = atomic_update_settings(ws, json!({"suggestion_exclusions": [pattern]}))
        .expect("saved exclusion reports pending");
    assert_eq!(
        result,
        Some(QueryResult::SuggestionSettingsUpdated {
            disabled: None,
            purge: Some(quickthorn_api::ExclusionPurgeOutcome::Pending),
            fresh: false,
            history: None,
            recent_folders: None,
        })
    );
    assert!(settings
        .load()
        .expect("saved settings")
        .navigation
        .suggestion_exclusions
        .contains(&pattern));
    assert!(observe(ws, 0, 50)
        .records
        .iter()
        .all(|row| row.target != alpha));
    assert!(folder_rows(ws, FolderSearchSource::Suggested)
        .iter()
        .all(|row| row.target != alpha));
    visit(ws, "/alpha");
    assert!(
        observe(ws, 0, 50)
            .records
            .iter()
            .all(|row| row.target != alpha),
        "installed matcher must refuse a new visit"
    );
}

fn atomic_assert_purge_retries(
    ws: &mut Workspace,
    suggestions: &Path,
    before: &quickthorn_api::FolderSuggestionsWindow,
) {
    ws.flush_suggestions()
        .expect("retry without resubmitting settings");
    let stored = ready(suggestions);
    assert!(stored.epoch > before.epoch);
    assert_eq!(stored.records.len(), before.records.len() - 1);
    assert!(stored
        .records
        .iter()
        .all(|record| !favorite_target_display(&target_of(&record.path)).contains("alpha")));
}

#[test]
fn atomic_purge_lock_io_stays_pending_with_matcher_and_retries() {
    let (dir, settings, suggestions, mut ws, before) = atomic_purge_fixture();
    let blocker = dir.path().join(LOCK_FILE_NAME);
    std::fs::remove_file(&blocker).expect("remove unlocked lock file");
    std::fs::create_dir(&blocker).expect("block lock open");
    let store_before = file_bytes(&suggestions);
    atomic_assert_pending_exclusion(&mut ws, &settings, &before);
    assert_eq!(file_bytes(&suggestions), store_before);
    std::fs::remove_dir(&blocker).expect("repair lock open");
    atomic_assert_purge_retries(&mut ws, &suggestions, &before);
}

#[cfg(windows)]
#[test]
fn atomic_purge_publish_io_stays_pending_with_matcher_and_retries() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_dir, settings, suggestions, mut ws, before) = atomic_purge_fixture();
    let blocker = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&suggestions)
        .expect("allow reads but refuse replacement");
    let store_before = file_bytes(&suggestions);
    atomic_assert_pending_exclusion(&mut ws, &settings, &before);
    assert_eq!(file_bytes(&suggestions), store_before);
    drop(blocker);
    atomic_assert_purge_retries(&mut ws, &suggestions, &before);
}

#[cfg(windows)]
#[test]
fn atomic_purge_read_io_stays_pending_across_failed_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_dir, settings, suggestions, mut ws, before) = atomic_purge_fixture();
    let store_before = file_bytes(&suggestions);
    let blocker = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&suggestions)
        .expect("refuse store reads");
    atomic_assert_pending_exclusion(&mut ws, &settings, &before);
    assert!(
        ws.flush_suggestions().is_err(),
        "failed read must retain the purge for another retry"
    );
    drop(blocker);
    assert_eq!(file_bytes(&suggestions), store_before);
    atomic_assert_purge_retries(&mut ws, &suggestions, &before);
}

fn foreign_exclusion_fixture(queued_before: bool) {
    let dir = tempfile::tempdir().expect("dir");
    let settings = write_settings(dir.path(), &enabled_settings(""));
    let store = dir.path().join(FILE_NAME);
    let mut a = open_ws(&["/alpha", "/beta"]);
    a.set_settings_store(SettingsStore::at(settings.path()));
    attach(&mut a, &store, settings.path());
    visit(&mut a, "/beta");
    if !queued_before {
        visit(&mut a, "/alpha");
    }
    a.flush_suggestions().expect("seed records");
    let mut b = open_ws(&["/alpha", "/beta"]);
    b.set_settings_store(SettingsStore::at(settings.path()));
    let clock = quickthorn_testkit::TestClock::new(Duration::ZERO);
    b.attach_suggestions_store(
        store.clone(),
        quickthorn_core::suggestions::SuggestionsAttachOptions {
            probe: SettingsSuggestionsProbe::new(settings.path(), false),
            day: Arc::new(FixedUtcDay(TODAY)),
            clock: Arc::new(clock.clone()),
            trace: None,
            roots: roots(),
            background_tick: None,
            timings: SuggestionTimings::default(),
        },
    )
    .expect("attach B before exclusion");
    let _ = b.drives().read();
    if queued_before {
        visit(&mut b, "/alpha");
    }
    let pattern = exclusion_pattern(&text_path(&["alpha"])).expect("pattern");
    let result = atomic_update_settings(&mut a, json!({"suggestion_exclusions": [pattern]}))
        .expect("save A exclusion");
    assert!(matches!(
        result,
        Some(QueryResult::SuggestionSettingsUpdated {
            purge: Some(quickthorn_api::ExclusionPurgeOutcome::Completed),
            ..
        })
    ));
    if !queued_before {
        clock.advance(Duration::from_secs(30));
        b.poll_folder_work(); // existing process must refresh its matcher in the background
        visit(&mut b, "/alpha");
        assert!(
            observe(&mut b, 0, 50)
                .records
                .iter()
                .all(|row| !row.display_path.contains("alpha")),
            "background refresh must install the saved matcher"
        );
    }
    b.flush_suggestions().expect("B flush");
    assert!(
        ready(&store)
            .records
            .iter()
            .all(|row| row.path != text_path(&["alpha"])),
        "B must never persist a folder excluded by A"
    );
    assert!(observe(&mut b, 0, 50)
        .records
        .iter()
        .all(|row| !row.display_path.contains("alpha")));
}

#[test]
fn foreign_exclusion_blocks_later_visits_in_running_workspace() {
    foreign_exclusion_fixture(false);
}

#[test]
fn foreign_exclusion_filters_visits_queued_before_the_settings_save() {
    foreign_exclusion_fixture(true);
}

#[test]
fn atomic_never_suggest_retries_an_already_saved_pending_exclusion() {
    let (dir, _settings, store, mut ws, before) = atomic_purge_fixture();
    let alpha = before
        .records
        .iter()
        .find(|row| row.display_path.contains("alpha"))
        .expect("alpha")
        .target
        .clone();
    let bytes = file_bytes(&store);
    let lock = hold_store_lock(dir.path());
    for _ in 0..2 {
        assert_eq!(
            forget(&mut ws, &alpha, true).expect("exclusion save"),
            Some(QueryResult::ForgetSuggestion(
                ForgetSuggestionOutcome::ForgottenAndExcludedPurgePending
            ))
        );
        assert_eq!(file_bytes(&store), bytes);
        assert!(observe(&mut ws, 0, 50)
            .records
            .iter()
            .all(|row| row.target != alpha));
    }
    drop(lock);
    atomic_assert_purge_retries(&mut ws, &store, &before);
}
