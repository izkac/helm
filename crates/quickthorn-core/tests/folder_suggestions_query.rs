//! Folder-query Suggested source: section order, paging, and 8b byte equality.
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteRecord, FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderSearchArgs,
    FolderSearchSource, FolderSearchWindow, FolderWorkStatus, ForgetSuggestionOutcome, PaneSide,
};
use quickthorn_core::suggestions::{
    write_store, FixedSuggestionsProbe, FixedUtcDay, StoreSnapshot, SuggestionPath,
    SuggestionRoots, SuggestionTimings, SuggestionsAttachOptions, VisitRecord, CORRUPT_FILE_NAME,
    EMPTY_VIEW_SECTION_SIZE, FILE_NAME,
};
use quickthorn_core::{favorite_local_target, Clock, FavoriteStore, Workspace};
use quickthorn_platform::drives::{DriveCache, DriveProbe, DriveSnapshot};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind, TestClock};
use quickthorn_vfs::{MountTable, VPath};

const SECTION: usize = EMPTY_VIEW_SECTION_SIZE;

struct Probe {
    hits: Arc<AtomicUsize>,
}

impl DriveProbe for Probe {
    fn probe(&self) -> DriveSnapshot {
        self.hits.fetch_add(1, Ordering::SeqCst);
        DriveSnapshot {
            entries: Vec::new(),
            errors: Vec::new(),
        }
    }
}

struct Built {
    dir: tempfile::TempDir,
    workspace: Workspace,
    vfs: Arc<FakeVfs>,
    probe_hits: Arc<AtomicUsize>,
    suggestions: PathBuf,
}

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn suggestion_path(display: &str) -> SuggestionPath {
    match favorite_local_target(&path(display)) {
        quickthorn_api::FavoriteTarget::Local { segments } => SuggestionPath::Local { segments },
        quickthorn_api::FavoriteTarget::SavedConnection { .. }
        | quickthorn_api::FavoriteTarget::Template { .. }
        | quickthorn_api::FavoriteTarget::RemoteTemplate { .. }
        | quickthorn_api::FavoriteTarget::UnresolvedLegacy { .. } => SuggestionPath::Local {
            segments: Vec::new(),
        },
    }
}

fn record(id: &str, name: &str, folder: &str) -> FavoriteRecord {
    FavoriteRecord::folder(id, name, favorite_local_target(&path(folder)))
}

fn settle(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing must finish");
}

fn drives() -> (DriveCache, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let cache = DriveCache::new(Box::new(Probe {
        hits: Arc::clone(&hits),
    }));
    (cache, hits)
}

fn vfs_with(folders: &[&str]) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/");
    for folder in folders {
        builder = builder.dir(folder);
    }
    Arc::new(
        builder
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    )
}

fn write_favorites(dir: &Path, records: Vec<FavoriteRecord>) -> FavoriteStore {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<quickthorn_api::FavoriteGroup>,
    }
    let store = FavoriteStore::at(dir.join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: records,
            group: Vec::new(),
        })
        .expect("favorites document"),
    )
    .expect("seed favorites");
    store
}

fn write_suggestions(file: &Path, scored: &[(&str, f64)]) {
    let today = visit_day();
    let mut snapshot = StoreSnapshot {
        instance: "fs-query".into(),
        epoch: 1,
        records: scored
            .iter()
            .map(|(folder, visits)| VisitRecord {
                path: suggestion_path(folder),
                visits: *visits,
                last_visit: today,
            })
            .collect(),
    };
    write_store(file, &mut snapshot, today).expect("seed suggestions");
}

fn visit_day() -> i64 {
    quickthorn_core::suggestions::SuggestionDay {
        year: 2026,
        month: 9,
        day: 29,
    }
    .to_utc_day()
    .expect("calendar day")
}

fn attach(workspace: &mut Workspace, file: &Path, effective: bool) {
    let clock = TestClock::new(Duration::ZERO);
    let shared: Arc<dyn Clock> = Arc::new(clock);
    workspace
        .attach_suggestions_store(
            file.to_path_buf(),
            SuggestionsAttachOptions {
                probe: FixedSuggestionsProbe::new(effective, false, false),
                day: Arc::new(FixedUtcDay(visit_day())),
                clock: shared,
                trace: None,
                roots: SuggestionRoots {
                    temp: vec![file.join("temp-root")],
                    trash: vec![file.join("trash-root")],
                    data_dir: file.join("data"),
                    home: file.join("home"),
                },
                background_tick: None,
                timings: SuggestionTimings::default(),
            },
        )
        .expect("attach suggestions");
}

fn open_workspace(folders: &[&str], left: &str, right: &str) -> Built {
    let dir = tempfile::tempdir().expect("directory");
    let vfs = vfs_with(folders);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let (cache, probe_hits) = drives();
    let workspace =
        Workspace::new_with_drives(mounts, path(left), path(right), cache).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        settle(&workspace, side);
    }
    Built {
        suggestions: dir.path().join(FILE_NAME),
        dir,
        workspace,
        vfs,
        probe_hits,
    }
}

fn arm_provider_counters(vfs: &FakeVfs) {
    for op in [
        OpKind::List,
        OpKind::Metadata,
        OpKind::Read,
        OpKind::Write,
        OpKind::Mkdir,
        OpKind::Delete,
    ] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
}

fn assert_query_did_no_io(built: &Built, before_hits: usize) {
    assert_eq!(
        built.probe_hits.load(Ordering::SeqCst),
        before_hits,
        "the folder query must not probe drives"
    );
    assert!(
        built
            .vfs
            .fault_reports()
            .iter()
            .all(|report| report.calls_seen == 0),
        "the folder query must not call the provider: {:?}",
        built.vfs.fault_reports()
    );
}

fn paths_of(window: &FolderSearchWindow) -> Vec<String> {
    window
        .rows
        .iter()
        .map(|row| row.path.as_str().to_owned())
        .collect()
}

fn suggested_flag(row: &quickthorn_api::FolderSearchRow) -> bool {
    serde_json::to_string(row)
        .expect("row json")
        .contains("\"suggested\":true")
}

fn visit_folders(workspace: &mut Workspace, folders: &[&str]) {
    for folder in folders {
        workspace
            .navigate(PaneSide::Left, path(folder))
            .expect("visit");
        settle(workspace, PaneSide::Left);
    }
}

/// Eight learned folders, three favorites, and more than five recents.
fn section_fixture() -> Built {
    let folders = [
        "/invoke", "/right", "/fava", "/favb", "/favc", "/s1", "/s2", "/s3", "/s4", "/s5", "/s6",
        "/r1", "/r2", "/r3", "/r4", "/r5", "/r6", "/r7",
    ];
    let mut built = open_workspace(&folders, "/right", "/invoke");
    let favorites = write_favorites(
        built.dir.path(),
        vec![
            record("fav-a", "Alpha", "/fava"),
            record("fav-b", "Beta", "/favb"),
            record("fav-c", "Gamma", "/favc"),
        ],
    );
    built
        .workspace
        .attach_hotlist_store(favorites)
        .expect("attach favorites");
    // Oldest visit first, so `/s1` is the newest session recent.
    visit_folders(
        &mut built.workspace,
        &["/r7", "/r6", "/r5", "/r4", "/r3", "/r2", "/r1", "/s1"],
    );
    built.workspace.record_successful_folder_visits();
    write_suggestions(
        &built.suggestions,
        &[
            ("/fava", 100.0),
            ("/invoke", 90.0),
            ("/s1", 80.0),
            ("/s2", 70.0),
            ("/s3", 60.0),
            ("/s4", 50.0),
            ("/s5", 40.0),
            ("/s6", 30.0),
        ],
    );
    attach(&mut built.workspace, &built.suggestions, true);
    // The captured invoking folder is the active pane, not the pane we walked.
    built.workspace.set_active_side(PaneSide::Right);
    built
}

#[test]
fn query_empty_all_orders_favorites_then_suggested_then_unseen_recents() {
    let built = section_fixture();
    arm_provider_counters(&built.vfs);
    let hits = built.probe_hits.load(Ordering::SeqCst);
    let page = built
        .workspace
        .folder_search(FolderSearchArgs::default())
        .expect("empty All");
    assert_query_did_no_io(&built, hits);

    let expected_suggested = (1..=SECTION).map(|n| format!("/s{n}")).collect::<Vec<_>>();
    let expected_recents = (1..=SECTION).map(|n| format!("/r{n}")).collect::<Vec<_>>();
    let mut expected = vec!["/fava".to_owned(), "/favb".to_owned(), "/favc".to_owned()];
    expected.extend(expected_suggested.iter().cloned());
    expected.extend(expected_recents.iter().cloned());
    assert_eq!(paths_of(&page), expected, "rows={page:?}");

    let by_path = |folder: &str| {
        page.rows
            .iter()
            .find(|row| row.path.as_str() == folder)
            .unwrap_or_else(|| panic!("{folder} missing"))
    };
    assert_eq!(
        page.rows
            .iter()
            .filter_map(|row| row.favorite_id.as_deref())
            .collect::<Vec<_>>(),
        ["fav-a", "fav-b", "fav-c"]
    );
    // folder-navigation: a favorite target "appears only as the favorite" and
    // Suggested results "never ... relabel favorites", so a learned favorite
    // keeps its row without the Suggested flag (coordinator ruling, group 9
    // native check; the merged-result badge is for suggested recents).
    assert!(
        !suggested_flag(by_path("/fava")),
        "a favorite keeps its row and is never relabeled as a suggestion"
    );
    assert!(!suggested_flag(by_path("/favb")));
    assert!(by_path("/s1").recent && suggested_flag(by_path("/s1")));
    assert!(by_path("/r1").recent && !suggested_flag(by_path("/r1")));
    assert!(page.rows.iter().all(|row| row.path.as_str() != "/invoke"));
    assert!(page.rows.iter().all(|row| row.path.as_str() != "/s6"));
    assert!(page.rows.iter().all(|row| row.path.as_str() != "/r6"));
    let recent = built
        .workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Recent,
            ..Default::default()
        })
        .expect("recent filter");
    let shared = by_path("/s1");
    let recent_row = recent
        .rows
        .iter()
        .find(|row| row.path.as_str() == "/s1")
        .expect("/s1 recent");
    assert_eq!(
        shared.id, recent_row.id,
        "one typed-target id for the merged row"
    );
}

#[test]
fn query_suggested_filter_pages_in_rank_order() {
    let folders = ["/left", "/right", "/a", "/b", "/c", "/d", "/e", "/f"];
    let mut built = open_workspace(&folders, "/left", "/right");
    write_suggestions(
        &built.suggestions,
        &[
            ("/a", 6.0),
            ("/b", 5.0),
            ("/c", 4.0),
            ("/d", 3.0),
            ("/e", 2.0),
            ("/f", 1.0),
        ],
    );
    attach(&mut built.workspace, &built.suggestions, true);
    let ranked = ["/a", "/b", "/c", "/d", "/e", "/f"];
    let window = 3u32;
    let page = built
        .workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Suggested,
            len: window,
            ..Default::default()
        })
        .expect("suggested page");
    assert_eq!(page.total, ranked.len() as u64);
    assert!(page.more);
    assert_eq!(paths_of(&page), ranked[..window as usize]);
    assert!(page.rows.iter().all(suggested_flag));
    let rest = built
        .workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Suggested,
            offset: u64::from(window),
            len: window,
            ..Default::default()
        })
        .expect("next page");
    assert_eq!(
        paths_of(&rest),
        ranked[window as usize..window as usize * 2]
    );
    assert_eq!(rest.total, ranked.len() as u64);
    assert!(!rest.more, "the second page ends on the last suggestion");
    assert!(built
        .workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Suggested,
            len: 201,
            ..Default::default()
        })
        .is_err());
}

#[test]
fn query_quick_menu_appends_suggested_without_moving_rows() {
    let built = section_fixture();
    let context = built
        .workspace
        .capture_folder_context(Some(PaneSide::Right));
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    arm_provider_counters(&built.vfs);
    let hits = built.probe_hits.load(Ordering::SeqCst);
    let menu = built
        .workspace
        .folder_quick_menu(context, &keymap)
        .expect("quick menu");
    assert_query_did_no_io(&built, hits);

    let kinds: Vec<_> = menu
        .sections
        .iter()
        .map(|section| match section {
            quickthorn_api::FolderQuickMenuSection::Ungrouped { .. } => "favorites",
            quickthorn_api::FolderQuickMenuSection::Group { .. } => "group",
            quickthorn_api::FolderQuickMenuSection::Project { .. } => "project",
            quickthorn_api::FolderQuickMenuSection::Recent { .. } => "recent",
            quickthorn_api::FolderQuickMenuSection::Suggested { .. } => "suggested",
        })
        .collect();
    assert_eq!(kinds, ["favorites", "recent", "suggested"]);

    let rows = |kind: &str| -> Vec<String> {
        menu.sections
            .iter()
            .find_map(|section| {
                let (name, rows) = match section {
                    quickthorn_api::FolderQuickMenuSection::Ungrouped { rows } => {
                        ("favorites", rows)
                    }
                    quickthorn_api::FolderQuickMenuSection::Recent { rows } => ("recent", rows),
                    quickthorn_api::FolderQuickMenuSection::Suggested { rows } => {
                        ("suggested", rows)
                    }
                    quickthorn_api::FolderQuickMenuSection::Group { .. } => return None,
                    quickthorn_api::FolderQuickMenuSection::Project { .. } => return None,
                };
                (name == kind).then(|| {
                    rows.iter()
                        .map(|row| row.path.as_str().to_owned())
                        .collect()
                })
            })
            .unwrap_or_else(|| panic!("missing {kind}"))
    };
    assert_eq!(rows("favorites"), ["/fava", "/favb", "/favc"]);
    assert_eq!(rows("recent"), ["/s1", "/r1", "/r2", "/r3", "/r4"]);
    assert_eq!(rows("suggested"), ["/s2", "/s3", "/s4", "/s5", "/s6"]);
    assert!(rows("suggested").len() <= SECTION);
    assert!(menu.sections.iter().all(|section| match section {
        quickthorn_api::FolderQuickMenuSection::Suggested { rows } => !rows.is_empty(),
        _ => true,
    }));
}

#[derive(Clone, Copy)]
enum StoreMode {
    Plain,
    Off,
    Empty,
    Newer,
    BackupFailed,
}

fn equality_workspace(mode: StoreMode) -> Built {
    let mut built = open_workspace(
        &["/left", "/right", "/fav", "/recent-a", "/recent-b"],
        "/left",
        "/right",
    );
    let favorites = write_favorites(built.dir.path(), vec![record("fav", "Saved", "/fav")]);
    built
        .workspace
        .attach_hotlist_store(favorites)
        .expect("attach favorites");
    visit_folders(&mut built.workspace, &["/recent-a", "/recent-b"]);
    built.workspace.record_successful_folder_visits();
    match mode {
        StoreMode::Plain => {}
        StoreMode::Off => {
            write_suggestions(&built.suggestions, &[("/recent-a", 4.0), ("/fav", 9.0)]);
            attach(&mut built.workspace, &built.suggestions, false);
        }
        StoreMode::Empty => attach(&mut built.workspace, &built.suggestions, true),
        StoreMode::Newer => {
            std::fs::write(
                &built.suggestions,
                "version = 2\ninstance = \"fs-new\"\nepoch = 1\n",
            )
            .expect("newer file");
            attach(&mut built.workspace, &built.suggestions, true);
        }
        StoreMode::BackupFailed => {
            std::fs::write(&built.suggestions, "version = 1\nnot-toml {").expect("corrupt");
            std::fs::create_dir(built.dir.path().join(CORRUPT_FILE_NAME)).expect("backup dir");
            attach(&mut built.workspace, &built.suggestions, true);
        }
    }
    built
}

fn query_bytes(workspace: &Workspace) -> Vec<u8> {
    let mut bytes = Vec::new();
    for args in [
        FolderSearchArgs::default(),
        FolderSearchArgs {
            text: "recent".into(),
            ..Default::default()
        },
        FolderSearchArgs {
            source: FolderSearchSource::Recent,
            ..Default::default()
        },
        FolderSearchArgs {
            source: FolderSearchSource::Suggested,
            ..Default::default()
        },
    ] {
        let mut window = workspace.folder_search(args).expect("query");
        // Counts background project look-ups, not anything the query found.
        if let Some(project) = &mut window.project {
            project.revision.clear();
        }
        bytes.extend(serde_json::to_vec(&window).expect("window json"));
    }
    bytes
}

#[test]
fn query_disabled_inactive_and_empty_match_plain_bytes() {
    let plain = equality_workspace(StoreMode::Plain);
    arm_provider_counters(&plain.vfs);
    let hits = plain.probe_hits.load(Ordering::SeqCst);
    let plain_bytes = query_bytes(&plain.workspace);
    assert_query_did_no_io(&plain, hits);
    let plain_text = String::from_utf8(plain_bytes.clone()).expect("utf-8");
    assert!(
        !plain_text.contains("\"suggested\":true"),
        "8b rows do not carry a suggestion badge"
    );
    for mode in [
        StoreMode::Off,
        StoreMode::Empty,
        StoreMode::Newer,
        StoreMode::BackupFailed,
    ] {
        let built = equality_workspace(mode);
        arm_provider_counters(&built.vfs);
        let hits = built.probe_hits.load(Ordering::SeqCst);
        let bytes = query_bytes(&built.workspace);
        assert_query_did_no_io(&built, hits);
        assert_eq!(
            bytes, plain_bytes,
            "mode output diverged from a workspace with no suggestions"
        );
    }
}

fn search_paths(workspace: &Workspace, text: &str) -> Vec<String> {
    let page = workspace
        .folder_search(FolderSearchArgs {
            text: text.into(),
            ..Default::default()
        })
        .expect("search");
    paths_of(&page)
}

fn source_paths(workspace: &Workspace, source: FolderSearchSource) -> Vec<String> {
    let page = workspace
        .folder_search(FolderSearchArgs {
            source,
            ..Default::default()
        })
        .expect("filter");
    paths_of(&page)
}

/// A favorite named `src`, plus two non-favorite `src` folders. `/work/src`
/// was visited first, so `/other/src` is the newer session recent, but
/// `/work/src` has the higher suggestion score.
fn src_tie_workspace(effective: bool) -> Built {
    let folders = [
        "/left",
        "/right",
        "/pinned",
        "/pinned/src",
        "/work",
        "/work/src",
        "/other",
        "/other/src",
    ];
    let mut built = open_workspace(&folders, "/left", "/right");
    let favorites = write_favorites(
        built.dir.path(),
        vec![record("fav-src", "src", "/pinned/src")],
    );
    built
        .workspace
        .attach_hotlist_store(favorites)
        .expect("attach favorites");
    visit_folders(&mut built.workspace, &["/work/src", "/other/src"]);
    built.workspace.record_successful_folder_visits();
    write_suggestions(
        &built.suggestions,
        &[("/work/src", 10.0), ("/other/src", 1.0)],
    );
    attach(&mut built.workspace, &built.suggestions, effective);
    built
}

#[test]
fn ranking_frequent_src_beats_a_newer_visit() {
    let built = src_tie_workspace(true);
    assert_eq!(
        search_paths(&built.workspace, "src"),
        ["/pinned/src", "/work/src", "/other/src"],
        "favorite first, then suggestion rank, not recency"
    );
}

#[test]
fn ranking_match_class_beats_suggestion_score() {
    let folders = [
        "/left",
        "/right",
        "/plain",
        "/plain/src",
        "/misc",
        "/misc/mysrc",
    ];
    let mut built = open_workspace(&folders, "/left", "/right");
    visit_folders(&mut built.workspace, &["/plain/src"]);
    built.workspace.record_successful_folder_visits();
    write_suggestions(&built.suggestions, &[("/misc/mysrc", 80.0)]);
    attach(&mut built.workspace, &built.suggestions, true);
    assert_eq!(
        search_paths(&built.workspace, "src"),
        ["/plain/src", "/misc/mysrc"],
        "an exact name outranks a path that merely contains the text"
    );
}

#[test]
fn ranking_disabled_keeps_recency_order() {
    let built = src_tie_workspace(false);
    assert_eq!(
        search_paths(&built.workspace, "src"),
        ["/pinned/src", "/other/src", "/work/src"],
        "a disabled store leaves the recency tie-break"
    );
}

#[test]
fn ranking_pick_only_leaves_suggestions_and_recents_unchanged() {
    let folders = ["/left", "/right", "/picked"];
    let mut built = open_workspace(&folders, "/left", "/right");
    write_suggestions(&built.suggestions, &[("/picked", 4.0)]);
    attach(&mut built.workspace, &built.suggestions, true);
    let before_file = std::fs::read(&built.suggestions).expect("suggestions file");
    let before_live = built.workspace.suggestions_live_displays_for_test();
    let before_recent = source_paths(&built.workspace, FolderSearchSource::Recent);
    let target = favorite_local_target(&path("/picked"));
    let resolved = built
        .workspace
        .resolve_folder_destination(FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: Some(target.clone()),
            path: None,
            source: FolderSearchSource::Suggested,
            context: None,
            side: None,
        })
        .expect("pick");
    assert_eq!(resolved.target, target);
    assert_eq!(
        std::fs::read(&built.suggestions).expect("suggestions file"),
        before_file
    );
    assert_eq!(
        built.workspace.suggestions_live_displays_for_test(),
        before_live
    );
    assert_eq!(
        source_paths(&built.workspace, FolderSearchSource::Recent),
        before_recent
    );
}

#[test]
fn ranking_forget_removes_the_folder_from_recents_and_the_file() {
    let folders = [
        "/left",
        "/right",
        "/forget-me",
        "/still-recent",
        "/keep-fav",
    ];
    let mut built = open_workspace(&folders, "/left", "/right");
    let favorites = write_favorites(built.dir.path(), vec![record("keep", "Keep", "/keep-fav")]);
    built
        .workspace
        .attach_hotlist_store(favorites)
        .expect("attach favorites");
    visit_folders(&mut built.workspace, &["/still-recent", "/forget-me"]);
    built.workspace.record_successful_folder_visits();
    write_suggestions(&built.suggestions, &[("/forget-me", 5.0)]);
    attach(&mut built.workspace, &built.suggestions, true);
    let target = favorite_local_target(&path("/forget-me"));
    let report = built
        .workspace
        .forget_suggestion(&target, false, &[])
        .expect("forget");
    assert_eq!(report.outcome, ForgetSuggestionOutcome::Forgotten);
    assert!(report.pattern.is_none());
    assert!(
        !source_paths(&built.workspace, FolderSearchSource::Suggested)
            .iter()
            .any(|folder| folder == "/forget-me")
    );
    let recent = source_paths(&built.workspace, FolderSearchSource::Recent);
    assert!(
        !recent.iter().any(|folder| folder == "/forget-me"),
        "session recents lose the forgotten folder: {recent:?}"
    );
    assert!(recent.iter().any(|folder| folder == "/still-recent"));
    assert_eq!(
        source_paths(&built.workspace, FolderSearchSource::Favorites),
        ["/keep-fav"]
    );
    let stored = std::fs::read_to_string(&built.suggestions).expect("suggestions file");
    assert!(
        !stored.contains("forget-me"),
        "the suggestions file drops the folder: {stored}"
    );
    assert_eq!(
        built
            .workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("tab")
            .path(),
        &path("/forget-me"),
        "forgetting does not close the open tab"
    );
}

fn open_args(workspace: &Workspace, intent: &str, folder: &str) -> FolderOpenArgs {
    FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: Some(favorite_local_target(&path(folder))),
            path: None,
            source: FolderSearchSource::Suggested,
            context: None,
            side: None,
        },
        context: workspace.capture_folder_context(Some(PaneSide::Left)),
        mode: FolderOpenMode::Current,
        existing_tab: None,
        intent: intent.into(),
    }
}

fn settle_open(workspace: &mut Workspace, intent: &str) -> quickthorn_api::FolderOpenResult {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let result = workspace.folder_open_result(intent).expect("open result");
        if result.status != FolderWorkStatus::Pending {
            return result;
        }
        assert!(Instant::now() < until, "open never finished");
        std::thread::yield_now();
    }
}

#[test]
fn ranking_missing_folder_offers_forget_without_dropping_the_record() {
    let mut built = open_workspace(&["/left", "/right"], "/left", "/right");
    write_suggestions(&built.suggestions, &[("/gone", 3.0)]);
    attach(&mut built.workspace, &built.suggestions, true);
    let before = built.workspace.suggestions_live_displays_for_test();

    built
        .workspace
        .begin_folder_open(open_args(
            &built.workspace,
            "plain-missing",
            "/not-suggested",
        ))
        .expect("begin plain");
    let plain = settle_open(&mut built.workspace, "plain-missing");
    assert_eq!(plain.status, FolderWorkStatus::Failed);
    assert!(!plain.offer_forget);

    built
        .workspace
        .begin_folder_open(open_args(&built.workspace, "gone", "/gone"))
        .expect("begin gone");
    let failed = settle_open(&mut built.workspace, "gone");
    assert_eq!(failed.status, FolderWorkStatus::Failed);
    assert!(failed.offer_forget);
    assert!(failed.error.is_some());
    assert_eq!(
        built.workspace.suggestions_live_displays_for_test(),
        before,
        "a failed activation does not forget"
    );
    assert_eq!(
        built
            .workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("tab")
            .path(),
        &path("/left")
    );
}

#[test]
fn review_empty_all_recent_band_keeps_visit_order() {
    // Group-5 review: a recent that is also a suggestion outside the top five
    // jumped ahead of newer recents. The third band is 8b's recent order.
    let folders = [
        "/left", "/right", "/s1", "/s2", "/s3", "/s4", "/s5", "/s6", "/r-new", "/r-old",
    ];
    let mut built = open_workspace(&folders, "/left", "/right");
    visit_folders(&mut built.workspace, &["/r-old", "/s6", "/r-new", "/left"]);
    built.workspace.record_successful_folder_visits();
    write_suggestions(
        &built.suggestions,
        &[
            ("/s1", 60.0),
            ("/s2", 50.0),
            ("/s3", 40.0),
            ("/s4", 30.0),
            ("/s5", 20.0),
            ("/s6", 10.0),
        ],
    );
    attach(&mut built.workspace, &built.suggestions, true);
    built.workspace.set_active_side(PaneSide::Right);
    let page = built
        .workspace
        .folder_search(FolderSearchArgs::default())
        .expect("empty All");
    let paths = paths_of(&page);
    let tail: Vec<_> = paths
        .iter()
        .skip_while(|path| path.as_str() != "/r-new")
        .cloned()
        .collect();
    assert_eq!(
        &paths[..SECTION],
        ["/s1", "/s2", "/s3", "/s4", "/s5"],
        "{paths:?}"
    );
    assert_eq!(
        tail.iter().take(3).collect::<Vec<_>>(),
        ["/r-new", "/s6", "/r-old"],
        "recents after Suggested stay in visit order: {paths:?}"
    );
}

#[test]
fn review_recent_filter_search_uses_suggestion_rank() {
    let built = src_tie_workspace(true);
    let page = built
        .workspace
        .folder_search(FolderSearchArgs {
            text: "src".into(),
            source: FolderSearchSource::Recent,
            ..Default::default()
        })
        .expect("recent search");
    assert_eq!(
        paths_of(&page),
        ["/work/src", "/other/src"],
        "a Recent-filter search still breaks name ties by suggestion rank"
    );
    assert_eq!(
        source_paths(&built.workspace, FolderSearchSource::Recent),
        ["/other/src", "/work/src"],
        "the empty Recent filter keeps visit order"
    );
}

#[test]
fn review_quick_menu_never_suggests_a_favorite_past_the_cap() {
    let mut folders: Vec<String> = vec!["/left".into(), "/right".into()];
    folders.extend((1..=13).map(|n| format!("/fav{n:02}")));
    let refs: Vec<&str> = folders.iter().map(String::as_str).collect();
    let mut built = open_workspace(&refs, "/left", "/right");
    let favorites = write_favorites(
        built.dir.path(),
        (1..=13)
            .map(|n| {
                record(
                    &format!("f{n:02}"),
                    &format!("Fav {n}"),
                    &format!("/fav{n:02}"),
                )
            })
            .collect(),
    );
    built
        .workspace
        .attach_hotlist_store(favorites)
        .expect("attach favorites");
    write_suggestions(&built.suggestions, &[("/fav13", 50.0)]);
    attach(&mut built.workspace, &built.suggestions, true);
    let context = built
        .workspace
        .capture_folder_context(Some(PaneSide::Right));
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let menu = built
        .workspace
        .folder_quick_menu(context, &keymap)
        .expect("quick menu");
    let suggested: Vec<String> = menu
        .sections
        .iter()
        .filter_map(|section| match section {
            quickthorn_api::FolderQuickMenuSection::Suggested { rows } => Some(rows),
            _ => None,
        })
        .flatten()
        .map(|row| row.path.as_str().to_owned())
        .collect();
    assert!(
        suggested.is_empty(),
        "a favorite target is never a Suggested row, even past the 12-row cap: {suggested:?}"
    );
}

#[test]
fn review_empty_all_flags_only_the_suggested_band() {
    // Coordinator native check (group 9): in the empty All view a learned
    // folder outside the Suggested band (the invoking folder, or rank 6+)
    // is a Recent row; flagging it `suggested` drew it as a suggestion.
    let built = section_fixture();
    let page = built
        .workspace
        .folder_search(FolderSearchArgs::default())
        .expect("empty All");
    let flagged: Vec<String> = page
        .rows
        .iter()
        .filter(|row| suggested_flag(row))
        .map(|row| row.path.as_str().to_owned())
        .collect();
    let expected: Vec<String> = (1..=SECTION).map(|n| format!("/s{n}")).collect();
    assert_eq!(
        flagged, expected,
        "only the Suggested band carries the flag"
    );
    let invoking = page.rows.iter().find(|row| row.path.as_str() == "/invoke");
    assert!(
        invoking.is_none_or(|row| !suggested_flag(row)),
        "the invoking folder is never flagged as a suggestion"
    );
}
