//! Task 12.2: the folder query and visit recording at the measured scale.
//!
//! 1,000 favorites, 500 suggestions (the record cap) and 200 recents (the
//! session cap). The assertions count work: provider calls, drive probes,
//! store writes and row totals. Elapsed times are printed for the evidence
//! README (run with `--release -- --nocapture`); nothing here asserts on them.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteRecord, FolderSearchArgs, FolderSearchSource, FolderSearchWindow, PaneSide,
};
use quickthorn_core::suggestions::{
    read_store, write_store, FixedSuggestionsProbe, FixedUtcDay, ReadStore, StoreSnapshot,
    SuggestionPath, SuggestionRoots, SuggestionTimings, SuggestionsAttachOptions, VisitRecord,
    EMPTY_VIEW_SECTION_SIZE, FILE_NAME, RECORD_CAP,
};
use quickthorn_core::{favorite_local_target, Clock, FavoriteStore, Workspace};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, VolumeKind,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind, TestClock};
use quickthorn_vfs::{MountTable, VPath};

const FAVORITES: usize = 1_000;
const SUGGESTIONS: usize = 500;
const RECENTS: usize = 200;
const TODAY: i64 = 20_000;

struct CountingProbe {
    hits: Arc<AtomicUsize>,
}

impl DriveProbe for CountingProbe {
    fn probe(&self) -> DriveSnapshot {
        self.hits.fetch_add(1, Ordering::SeqCst);
        DriveSnapshot {
            entries: vec![DriveEntry {
                root: volume_root("/"),
                label: "/".into(),
                kind: VolumeKind::Local,
                media: MediaKind::Fixed,
                access: DriveAccess::Reachable,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            }],
            errors: Vec::new(),
        }
    }
}

struct Scale {
    _dir: tempfile::TempDir,
    store: PathBuf,
    workspace: Workspace,
    vfs: Arc<FakeVfs>,
    probe_hits: Arc<AtomicUsize>,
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

fn favorite(n: usize) -> String {
    format!("/fav/f{n:04}")
}
fn suggestion(n: usize) -> String {
    format!("/sug/s{n:04}")
}
fn recent(n: usize) -> String {
    format!("/rec/r{n:04}")
}
fn fresh(n: usize) -> String {
    format!("/new/n{n:04}")
}

fn suggestion_path(display: &str) -> SuggestionPath {
    match favorite_local_target(&path(display)) {
        quickthorn_api::FavoriteTarget::Local { segments } => SuggestionPath::Local { segments },
        other => panic!("local fixture: {other:?}"),
    }
}

fn settle(workspace: &Workspace) {
    let session = workspace
        .column(PaneSide::Left)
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

fn write_favorites(dir: &Path) -> FavoriteStore {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<quickthorn_api::FavoriteGroup>,
    }
    let store = FavoriteStore::at(dir.join("hotlist.toml"));
    let favorite = (0..FAVORITES)
        .map(|n| {
            FavoriteRecord::folder(
                format!("fav-{n:04}"),
                format!("Favorite {n:04}"),
                favorite_local_target(&path(&favorite(n))),
            )
        })
        .collect();
    let document = Document {
        version: 2,
        revision: 1,
        favorite,
        group: Vec::new(),
    };
    std::fs::write(store.path(), toml::to_string(&document).expect("toml")).expect("favorites");
    store
}

fn write_suggestions(file: &Path) {
    let mut snapshot = StoreSnapshot {
        instance: "scale".into(),
        epoch: 1,
        records: (0..SUGGESTIONS)
            .map(|n| VisitRecord {
                path: suggestion_path(&suggestion(n)),
                visits: 1.0 + (SUGGESTIONS - n) as f64,
                last_visit: TODAY,
            })
            .collect(),
    };
    write_store(file, &mut snapshot, TODAY).expect("seed suggestions");
}

/// Recents come from real visits before the store is attached, so they are
/// not learned; then the 500-record store is attached and learning is on.
fn scale() -> Scale {
    let dir = tempfile::tempdir().expect("dir");
    let mut builder = FakeVfs::builder()
        .dir("/")
        .dir("/fav")
        .dir("/sug")
        .dir("/rec")
        .dir("/new");
    for n in 0..FAVORITES {
        builder = builder.dir(&favorite(n));
    }
    for n in 0..SUGGESTIONS {
        builder = builder.dir(&suggestion(n));
    }
    for n in 0..RECENTS {
        builder = builder.dir(&recent(n));
    }
    for n in 0..RECENTS {
        builder = builder.dir(&fresh(n));
    }
    let vfs = Arc::new(
        builder
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let probe_hits = Arc::new(AtomicUsize::new(0));
    let drives = DriveCache::new(Box::new(CountingProbe {
        hits: Arc::clone(&probe_hits),
    }));
    let mut workspace =
        Workspace::new_with_drives(mounts, path("/"), path("/"), drives).expect("workspace");
    settle(&workspace);
    workspace
        .attach_hotlist_store(write_favorites(dir.path()))
        .expect("attach favorites");
    for n in (0..RECENTS).rev() {
        workspace
            .navigate(PaneSide::Left, path(&recent(n)))
            .expect("visit recent");
        settle(&workspace);
    }
    workspace.record_successful_folder_visits();
    let store = dir.path().join(FILE_NAME);
    write_suggestions(&store);
    let clock: Arc<dyn Clock> = Arc::new(TestClock::new(Duration::ZERO));
    workspace
        .attach_suggestions_store(
            store.clone(),
            SuggestionsAttachOptions {
                probe: FixedSuggestionsProbe::new(true, false, false),
                day: Arc::new(FixedUtcDay(TODAY)),
                clock,
                trace: None,
                roots: SuggestionRoots {
                    temp: vec![volume_root("/tmp-root")],
                    trash: vec![volume_root("/trash-root")],
                    data_dir: volume_root("/quickthorn-data"),
                    home: volume_root("/home/me"),
                },
                background_tick: None,
                timings: SuggestionTimings::default(),
            },
        )
        .expect("attach suggestions");
    // Eligibility reads the cached snapshot; hydrate it once, like a frontend.
    workspace.drives().read();
    Scale {
        _dir: dir,
        store,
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

fn provider_calls(vfs: &FakeVfs) -> u64 {
    vfs.fault_reports()
        .iter()
        .map(|report| report.calls_seen)
        .sum()
}

fn search(workspace: &Workspace, text: &str, source: FolderSearchSource) -> FolderSearchWindow {
    workspace
        .folder_search(FolderSearchArgs {
            text: text.into(),
            source,
            len: 50,
            ..Default::default()
        })
        .expect("folder search")
}

fn p95(samples: &mut [Duration]) -> Duration {
    samples.sort();
    samples[(samples.len() * 95).div_ceil(100) - 1]
}

#[test]
fn scale_warm_queries_make_no_provider_calls_or_probes() {
    let scale = scale();
    let ws = &scale.workspace;
    assert_eq!(
        search(ws, "", FolderSearchSource::Favorites).total,
        FAVORITES as u64
    );
    assert_eq!(
        search(ws, "", FolderSearchSource::Suggested).total,
        SUGGESTIONS as u64
    );
    assert_eq!(
        search(ws, "", FolderSearchSource::Recent).total,
        RECENTS as u64
    );
    let store_before = std::fs::read(&scale.store).expect("store bytes");

    arm_provider_counters(&scale.vfs);
    let hits = scale.probe_hits.load(Ordering::SeqCst);
    let cases: [(&str, &str, FolderSearchSource); 5] = [
        ("empty All", "", FolderSearchSource::All),
        ("text All (f0420, s0420)", "0420", FolderSearchSource::All),
        ("text All (last recent)", "r0199", FolderSearchSource::All),
        ("Suggested filter", "", FolderSearchSource::Suggested),
        ("text Suggested", "s04", FolderSearchSource::Suggested),
    ];
    for (label, text, source) in cases {
        // One untimed warm-up query, then 20 timed warm queries.
        let first = search(ws, text, source);
        let mut samples = Vec::new();
        for _ in 0..20 {
            let started = Instant::now();
            let window = search(ws, text, source);
            samples.push(started.elapsed());
            assert_eq!(window.rows.len(), first.rows.len(), "{label}: stable rows");
        }
        println!(
            "SCALE query {label}: rows {} of {}, p95 {:?}",
            first.rows.len(),
            first.total,
            p95(&mut samples)
        );
    }
    // Favorites come first, so the band starts after all 1,000 of them.
    let empty = ws
        .folder_search(FolderSearchArgs {
            offset: FAVORITES as u64,
            len: 50,
            ..Default::default()
        })
        .expect("band page");
    let suggested_rows = empty
        .rows
        .iter()
        .filter(|row| row.path.as_str().starts_with("/sug/"))
        .count();
    assert_eq!(
        suggested_rows, EMPTY_VIEW_SECTION_SIZE,
        "empty All shows one bounded Suggested band"
    );

    assert_eq!(
        provider_calls(&scale.vfs),
        0,
        "warm queries called the provider"
    );
    assert_eq!(
        scale.probe_hits.load(Ordering::SeqCst),
        hits,
        "warm queries probed drives"
    );
    assert_eq!(
        std::fs::read(&scale.store).expect("store bytes"),
        store_before,
        "queries never write the store"
    );
}

#[test]
fn scale_visit_recording_makes_no_provider_calls_and_defers_the_write() {
    let mut scale = scale();
    let store_before = std::fs::read(&scale.store).expect("store bytes");
    let hits = scale.probe_hits.load(Ordering::SeqCst);
    let mut known = Vec::new();
    let mut new = Vec::new();
    arm_provider_counters(&scale.vfs);
    // Revisit known suggestions, then visit new folders while the store is
    // at its cap, so each new record also prunes the weakest one.
    for (folders, samples) in [
        ((0..RECENTS).map(suggestion).collect::<Vec<_>>(), &mut known),
        ((0..RECENTS).map(fresh).collect::<Vec<_>>(), &mut new),
    ] {
        for folder in folders {
            scale
                .workspace
                .navigate(PaneSide::Left, path(&folder))
                .expect("navigate");
            settle(&scale.workspace);
            let calls = provider_calls(&scale.vfs);
            let started = Instant::now();
            scale.workspace.record_successful_folder_visits();
            samples.push(started.elapsed());
            assert_eq!(
                provider_calls(&scale.vfs),
                calls,
                "recording the visit to {folder} called the provider"
            );
        }
    }
    assert_eq!(
        scale.probe_hits.load(Ordering::SeqCst),
        hits,
        "visits read the cached drive snapshot only"
    );
    assert_eq!(
        std::fs::read(&scale.store).expect("store bytes"),
        store_before,
        "no write before the debounce elapses"
    );
    // The learned effect, on disk: a revisited folder gained one visit, and at
    // the cap a one-visit newcomer is weaker than every seeded record, so the
    // prune drops it and the count stays at the cap.
    scale.workspace.flush_suggestions().expect("flush");
    let stored = match read_store(&scale.store, TODAY) {
        ReadStore::Ready(stored) => stored,
        other => panic!("store must be readable after flush: {other:?}"),
    };
    assert_eq!(stored.records.len(), RECORD_CAP, "the cap holds");
    let visits = |folder: &str| {
        stored
            .records
            .iter()
            .find(|record| record.path == suggestion_path(folder))
            .map(|record| record.visits)
    };
    let revisited = suggestion(RECENTS - 1);
    let seeded = 1.0 + (SUGGESTIONS - (RECENTS - 1)) as f64;
    assert_eq!(
        visits(&revisited),
        Some(seeded + 1.0),
        "{revisited} learned"
    );
    assert_eq!(
        visits(&fresh(RECENTS - 1)),
        None,
        "the weakest newcomer is pruned"
    );
    for (label, samples) in [
        ("known folder", &mut known),
        ("new folder at cap", &mut new),
    ] {
        let max = *samples.iter().max().expect("samples");
        println!(
            "SCALE visit {label}: {} visits, p95 {:?}, max {max:?}",
            samples.len(),
            p95(samples)
        );
    }
}
