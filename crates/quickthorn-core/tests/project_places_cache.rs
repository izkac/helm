//! Project-places task 4.3: the discovery worker caches folder records.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Event, PaneSide, ProjectPlacesStatus};
use quickthorn_core::project_discovery::PROJECT_DISCOVERY_MAX_FOLDERS;
use quickthorn_core::{to_api_event, EventSubscription, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind, TestClock};
use quickthorn_vfs::{
    DeleteMode, MountTable, ProviderKind, RenameOptions, TargetKind, VPath, VfsProvider,
    WriteOptions,
};

/// One past the session folder-record limit. The extra name is the record
/// the least-recently-used rule has to drop.
fn folder_fixture_count() -> usize {
    512 + 1
}

/// One past the session parsed-file limit.
fn parsed_fixture_count() -> usize {
    16 + 1
}

fn revalidate_after() -> Duration {
    Duration::from_secs(30)
}

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn places(label: &str) -> Vec<u8> {
    format!("version = 1\n\n[[place]]\nlabel = \"{label}\"\ntarget = \".\"\n").into_bytes()
}

fn local_with(builder: quickthorn_testkit::FakeVfsBuilder) -> Arc<FakeVfs> {
    Arc::new(builder.build().with_kind(ProviderKind::Local))
}

fn root_mount(vfs: &Arc<FakeVfs>) -> MountTable {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    mounts
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "condition was not reached");
}

fn wait_listed(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session();
    wait_until(|| session.is_complete());
}

fn wait_status(workspace: &Workspace, side: PaneSide, status: ProjectPlacesStatus) {
    wait_until(|| workspace.project_places_state(side).status == status);
}

fn wait_idle(workspace: &Workspace) {
    wait_until(|| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status != ProjectPlacesStatus::Pending)
            && workspace.project_discovery_busy() == 0
    });
}

fn settle(workspace: &Workspace) {
    wait_listed(workspace, PaneSide::Left);
    wait_listed(workspace, PaneSide::Right);
    wait_idle(workspace);
}

fn open_at(vfs: &Arc<FakeVfs>, left: &str, right: &str, clock: Arc<TestClock>) -> Workspace {
    let workspace = Workspace::new_with_clock(root_mount(vfs), path(left), path(right), clock)
        .expect("workspace");
    settle(&workspace);
    workspace
}

fn calls(vfs: &FakeVfs, op: OpKind) -> u64 {
    vfs.call_count(op)
}

fn discovery_calls(vfs: &FakeVfs) -> (u64, u64) {
    (
        calls(vfs, OpKind::MetadataNoFollow),
        calls(vfs, OpKind::ReadBoundedNoFollow),
    )
}

fn replace_file(vfs: &FakeVfs, file: &VPath, bytes: &[u8]) {
    let mut handle = vfs
        .write(file, WriteOptions::default())
        .expect("open places file");
    handle.write(bytes).expect("write places file");
    handle.finish().expect("publish places file");
}

fn listing_generation(workspace: &Workspace, side: PaneSide) -> u64 {
    workspace
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session()
        .generation()
}

fn flush_watch(clock: &TestClock, mut applied: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !applied() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        clock.advance(Duration::from_millis(200));
    }
    assert!(applied(), "the listing watch was not applied");
}

fn project_events(subscription: &EventSubscription) -> Vec<(PaneSide, String)> {
    subscription
        .drain()
        .into_iter()
        .filter_map(|tagged| match to_api_event(tagged) {
            Some(Event::ProjectPlacesChanged { pane, revision }) => Some((pane, revision)),
            _ => None,
        })
        .collect()
}

/// The fan-out thread delivers after the worker sends. Poll until the left
/// pane's latest revision is on the subscription, or the deadline passes.
fn left_revisions(workspace: &Workspace, subscription: &EventSubscription) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    loop {
        seen.extend(project_events(subscription));
        let left: Vec<String> = seen
            .iter()
            .filter(|(pane, _)| *pane == PaneSide::Left)
            .map(|(_, revision)| revision.clone())
            .collect();
        let current = workspace.project_places_state(PaneSide::Left).revision;
        if left.last().is_some_and(|revision| revision == &current) {
            return left;
        }
        if Instant::now() >= deadline {
            return left;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_fresh_folder_is_reused_with_zero_discovery_calls() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/proj")
            .dir("/proj/.quickthorn")
            .file_with_content("/proj/.quickthorn/places.toml", places("Alpha"))
            .dir("/other")
            .dir("/side"),
    );
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = open_at(&vfs, "/proj", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    let metadata_before_leave = calls(&vfs, OpKind::Metadata);

    workspace
        .navigate(PaneSide::Left, path("/other"))
        .expect("leave the project");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    wait_idle(&workspace);
    let folder_open = calls(&vfs, OpKind::Metadata) - metadata_before_leave;
    let cached = discovery_calls(&vfs);
    let reads = calls(&vfs, OpKind::Read);
    let metadata = calls(&vfs, OpKind::Metadata);

    workspace
        .navigate(PaneSide::Left, path("/proj"))
        .expect("return to the cached project");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);

    assert_eq!(discovery_calls(&vfs), cached);
    assert_eq!(calls(&vfs, OpKind::Read), reads);
    assert_eq!(calls(&vfs, OpKind::Metadata), metadata + folder_open);
}

#[test]
fn observing_a_stale_record_does_not_revalidate_until_the_folder_changes() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/proj")
            .dir("/proj/.quickthorn")
            .file_with_content("/proj/.quickthorn/places.toml", places("Alpha"))
            .dir("/other")
            .dir("/side"),
    );
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = open_at(&vfs, "/proj", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    let fresh = discovery_calls(&vfs);

    clock.advance(revalidate_after() - Duration::from_millis(1));
    let _ = workspace.project_places_state(PaneSide::Left);
    assert_eq!(discovery_calls(&vfs), fresh);

    workspace
        .navigate(PaneSide::Left, path("/other"))
        .expect("leave");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    wait_idle(&workspace);
    let before_fresh_return = discovery_calls(&vfs);
    workspace
        .navigate(PaneSide::Left, path("/proj"))
        .expect("return while the record is still inside the window");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    assert_eq!(discovery_calls(&vfs), before_fresh_return);
    let still_fresh = discovery_calls(&vfs);

    clock.advance(Duration::from_millis(1));
    let _ = workspace.project_places_state(PaneSide::Left);
    assert_eq!(discovery_calls(&vfs), still_fresh);

    workspace
        .navigate(PaneSide::Left, path("/other"))
        .expect("leave again");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    wait_idle(&workspace);
    let before_revalidate = discovery_calls(&vfs);
    workspace
        .navigate(PaneSide::Left, path("/proj"))
        .expect("return after the record is old");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    let (metadata, reads) = discovery_calls(&vfs);
    assert!(metadata > before_revalidate.0);
    assert_eq!(reads, before_revalidate.1);
}

#[test]
fn a_changed_fingerprint_is_reread_and_an_unchanged_file_is_not() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/changed")
            .dir("/changed/.quickthorn")
            .file_with_content("/changed/.quickthorn/places.toml", places("Short"))
            .dir("/kept")
            .dir("/kept/.quickthorn")
            .file_with_content("/kept/.quickthorn/places.toml", places("Kept"))
            .dir("/other")
            .dir("/side"),
    );
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = open_at(&vfs, "/changed", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    workspace
        .navigate(PaneSide::Left, path("/kept"))
        .expect("cache the second project");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);

    clock.advance(revalidate_after());
    replace_file(
        &vfs,
        &path("/changed/.quickthorn/places.toml"),
        &places("Short-edited-label"),
    );
    let before = discovery_calls(&vfs);
    workspace
        .navigate(PaneSide::Left, path("/changed"))
        .expect("revalidate the edited project");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    let after_changed = discovery_calls(&vfs);
    assert!(after_changed.1 > before.1);

    workspace
        .navigate(PaneSide::Left, path("/kept"))
        .expect("revalidate the untouched project");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    let after_kept = discovery_calls(&vfs);
    assert!(after_kept.0 > after_changed.0);
    assert_eq!(after_kept.1, after_changed.1);
}

#[test]
fn a_watch_of_places_toml_rereads_and_an_unrelated_name_does_not() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/proj")
            .dir("/proj/.quickthorn")
            .file_with_content("/proj/.quickthorn/places.toml", places("Alpha"))
            .file_with_content("/proj/notes.txt", b"notes".to_vec())
            .dir("/side"),
    );
    let script = vfs.watch_script(&path("/proj"));
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let workspace = open_at(&vfs, "/proj", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    let generation = listing_generation(&workspace, PaneSide::Left);
    let cached = discovery_calls(&vfs);

    script.emit(quickthorn_vfs::WatchEvent {
        path: path("/proj/notes.txt"),
        kind: quickthorn_vfs::WatchEventKind::Modified,
    });
    flush_watch(&clock, || {
        listing_generation(&workspace, PaneSide::Left) > generation
    });
    wait_idle(&workspace);
    assert_eq!(discovery_calls(&vfs), cached);

    let generation = listing_generation(&workspace, PaneSide::Left);
    replace_file(
        &vfs,
        &path("/proj/.quickthorn/places.toml"),
        &places("Alpha-from-the-watch"),
    );
    script.emit(quickthorn_vfs::WatchEvent {
        path: path("/proj/.quickthorn/places.toml"),
        kind: quickthorn_vfs::WatchEventKind::Modified,
    });
    flush_watch(&clock, || {
        listing_generation(&workspace, PaneSide::Left) > generation
    });
    wait_until(|| calls(&vfs, OpKind::ReadBoundedNoFollow) > cached.1);
    wait_idle(&workspace);
    let status = workspace.project_places_state(PaneSide::Left).status;
    assert_eq!(status, ProjectPlacesStatus::Active);
}

#[test]
fn a_reopened_workspace_discovers_again() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/proj")
            .dir("/proj/.quickthorn")
            .file_with_content("/proj/.quickthorn/places.toml", places("Alpha"))
            .dir("/side"),
    );
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let workspace = open_at(&vfs, "/proj", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    let first = discovery_calls(&vfs);
    drop(workspace);

    let workspace = open_at(&vfs, "/proj", "/side", clock);
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    let second = discovery_calls(&vfs);
    assert!(second.0 > first.0);
    assert!(second.1 > first.1);
}

#[test]
fn the_oldest_folder_record_is_the_one_that_is_probed_again() {
    let count = folder_fixture_count();
    let mut builder = FakeVfs::builder().dir("/side");
    for index in 0..count {
        builder = builder.dir(&format!("/f{index}"));
    }
    let vfs = local_with(builder);
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = open_at(&vfs, "/f0", "/f0", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);

    for index in 1..count {
        workspace
            .navigate(PaneSide::Left, path(&format!("/f{index}")))
            .expect("fill the folder cache");
        wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
        wait_idle(&workspace);
    }
    let filled = discovery_calls(&vfs);
    let oldest = 0;
    let newest = count - 1;

    workspace
        .navigate(PaneSide::Left, path(&format!("/f{oldest}")))
        .expect("revisit the evicted folder");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    wait_idle(&workspace);
    let after_oldest = discovery_calls(&vfs);
    assert!(after_oldest.0 > filled.0);

    workspace
        .navigate(PaneSide::Left, path(&format!("/f{newest}")))
        .expect("revisit the newest folder");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    wait_idle(&workspace);
    assert_eq!(discovery_calls(&vfs).0, after_oldest.0);
}

#[test]
fn the_oldest_parsed_file_is_reread_and_the_newest_is_not() {
    let count = parsed_fixture_count();
    let mut builder = FakeVfs::builder().dir("/side");
    for index in 0..count {
        let folder = format!("/p{index}");
        builder = builder
            .dir(&folder)
            .dir(&format!("{folder}/.quickthorn"))
            .file_with_content(
                &format!("{folder}/.quickthorn/places.toml"),
                places(&format!("Place{index}")),
            );
    }
    let vfs = local_with(builder);
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = open_at(&vfs, "/p0", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    for index in 1..count {
        workspace
            .navigate(PaneSide::Left, path(&format!("/p{index}")))
            .expect("fill the parsed-file cache");
        wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
        wait_idle(&workspace);
    }
    let filled = calls(&vfs, OpKind::ReadBoundedNoFollow);
    let oldest = 0;
    let newest = count - 1;

    workspace
        .navigate(PaneSide::Left, path(&format!("/p{oldest}")))
        .expect("revisit the evicted file");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    let after_oldest = calls(&vfs, OpKind::ReadBoundedNoFollow);
    assert!(after_oldest > filled);

    workspace
        .navigate(PaneSide::Left, path(&format!("/p{newest}")))
        .expect("revisit the newest file");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    assert_eq!(calls(&vfs, OpKind::ReadBoundedNoFollow), after_oldest);
}

#[test]
fn each_status_or_revision_change_emits_one_event() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/proj")
            .dir("/proj/.quickthorn")
            .file_with_content("/proj/.quickthorn/places.toml", places("Alpha"))
            .dir("/plain")
            .dir("/side"),
    );
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = open_at(&vfs, "/plain", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    let events = workspace.subscribe();
    let _ = project_events(&events);

    workspace
        .navigate(PaneSide::Left, path("/proj"))
        .expect("enter the project");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    let left = left_revisions(&workspace, &events);
    assert!(!left.is_empty());
    let revisions: Vec<u64> = left
        .iter()
        .map(|revision| revision.parse().expect("decimal revision"))
        .collect();
    assert!(revisions.windows(2).all(|pair| pair[1] > pair[0]));
    let state = workspace.project_places_state(PaneSide::Left);
    assert_eq!(
        left.last().map(String::as_str),
        Some(state.revision.as_str())
    );
}

#[test]
fn a_reload_rereads_a_fresh_cached_project() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/proj")
            .dir("/proj/.quickthorn")
            .file_with_content("/proj/.quickthorn/places.toml", places("Alpha"))
            .dir("/side"),
    );
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let workspace = open_at(&vfs, "/proj", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    let cached = discovery_calls(&vfs);
    let revision = workspace.project_places_state(PaneSide::Left).revision;

    workspace.reload_project_places();
    wait_until(|| {
        let state = workspace.project_places_state(PaneSide::Left);
        state.status == ProjectPlacesStatus::Active && state.revision != revision
    });
    wait_idle(&workspace);

    let again = discovery_calls(&vfs);
    assert!(again.0 > cached.0);
    assert!(again.1 > cached.1);
}

fn root_text(workspace: &Workspace, side: PaneSide) -> Option<String> {
    workspace
        .project_places_state(side)
        .root
        .map(|root| root.as_str().to_owned())
}

fn chain(depth: usize) -> (quickthorn_testkit::FakeVfsBuilder, String, Vec<String>) {
    let mut builder = FakeVfs::builder().dir("/side");
    let mut prefix = String::new();
    let mut prefixes = Vec::new();
    for index in 0..depth {
        prefix.push_str(&format!("/d{index}"));
        builder = builder.dir(&prefix);
        prefixes.push(prefix.clone());
    }
    (builder, prefix, prefixes)
}

#[test]
fn a_stale_empty_quickthorn_replaced_by_a_link_stays_invalid() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/.quickthorn")
            .file_with_content("/work/.quickthorn/places.toml", places("Outer"))
            .dir("/work/pkg")
            .dir("/work/pkg/.quickthorn")
            .symlink("/work/pkg/link-quickthorn", Some(TargetKind::Dir))
            .dir("/side"),
    );
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = open_at(&vfs, "/work/pkg", "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    assert_eq!(
        root_text(&workspace, PaneSide::Left).as_deref(),
        Some("/work")
    );

    workspace
        .navigate(PaneSide::Left, path("/side"))
        .expect("leave the cached folder");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    wait_idle(&workspace);
    clock.advance(revalidate_after());
    vfs.delete(&path("/work/pkg/.quickthorn"), DeleteMode::Single)
        .expect("remove the empty quickthorn directory");
    vfs.rename(
        &path("/work/pkg/link-quickthorn"),
        &path("/work/pkg/.quickthorn"),
        RenameOptions::default(),
    )
    .expect("replace the directory with a link");
    let quickthorn = path("/work/pkg/.quickthorn");
    vfs.schedule(FaultRule::delay(OpKind::MetadataNoFollow, Duration::ZERO).on_path(&quickthorn));
    let before = discovery_calls(&vfs);

    workspace
        .navigate(PaneSide::Left, path("/work/pkg"))
        .expect("revalidate the cached folder");
    wait_until(|| {
        workspace.project_places_state(PaneSide::Left).status != ProjectPlacesStatus::Pending
            && workspace.project_discovery_busy() == 0
    });
    let state = workspace.project_places_state(PaneSide::Left);
    assert_eq!(state.status, ProjectPlacesStatus::Invalid);
    assert_eq!(
        root_text(&workspace, PaneSide::Left).as_deref(),
        Some("/work/pkg")
    );
    assert!(!state.diagnostics.is_empty());
    assert!(
        vfs.fault_reports()[0].calls_seen > 0,
        "revalidation must stat .quickthorn itself"
    );
    assert_eq!(discovery_calls(&vfs).1, before.1);
    assert_eq!(calls(&vfs, OpKind::Read), 0);
}

#[test]
fn stale_revalidation_stays_inside_one_discovery_bound() {
    let depth = PROJECT_DISCOVERY_MAX_FOLDERS;
    let (builder, leaf, prefixes) = chain(depth);
    assert_eq!(prefixes.len(), depth);
    // One discovery may stat `.quickthorn` and `places.toml` once per folder it examines.
    let metadata_bound = (prefixes.len() * 2) as u64;
    let vfs = local_with(builder);
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = open_at(&vfs, &leaf, "/side", Arc::clone(&clock));
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);

    workspace
        .navigate(PaneSide::Left, path("/side"))
        .expect("leave the chain");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    wait_idle(&workspace);
    clock.advance(revalidate_after());
    for prefix in &prefixes {
        vfs.mkdir(&path(&format!("{prefix}/.quickthorn")))
            .expect("empty quickthorn directory");
    }
    let before = discovery_calls(&vfs);

    workspace
        .navigate(PaneSide::Left, path(&leaf))
        .expect("revalidate the stale chain");
    wait_until(|| discovery_calls(&vfs) != before);
    wait_idle(&workspace);
    let after = discovery_calls(&vfs);
    let metadata = after.0 - before.0;
    let reads = after.1 - before.1;
    assert!(
        metadata <= metadata_bound,
        "one discovery made {metadata} non-following metadata calls; this fixture allows {metadata_bound}"
    );
    assert!(reads <= 1, "one discovery made {reads} bounded reads");
}

#[cfg(any(windows, unix))]
fn directory_link(link: &std::path::Path, target: &std::path::Path) {
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("mklink")
        .success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("directory symlink");
}

#[cfg(any(windows, unix))]
#[test]
fn a_listed_quickthorn_directory_publishes_a_watched_places_edit() {
    let root = tempfile::tempdir().expect("temp");
    let physical = root.path().join("physical");
    let quickthorn = physical.join(".quickthorn");
    std::fs::create_dir_all(&quickthorn).expect("quickthorn");
    let file = quickthorn.join("places.toml");
    std::fs::write(
        &file,
        b"version = 1\n\n[[place]]\nlabel = \"Alpha\"\ntarget = \".\"\n",
    )
    .expect("seed");
    std::fs::create_dir(physical.join("side")).expect("side");
    std::fs::create_dir(root.path().join("start")).expect("start");
    let link = root.path().join("link");
    directory_link(&link, &physical);

    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_vfs::LocalProvider::new(
            root.path().to_path_buf(),
        )),
    );
    let mut workspace = Workspace::new_with_clock(
        mounts,
        path("/start"),
        path("/start"),
        Arc::new(quickthorn_core::SystemClock),
    )
    .expect("workspace");
    settle(&workspace);
    workspace
        .navigate(PaneSide::Left, path("/link/.quickthorn"))
        .expect("list the project quickthorn directory");
    wait_listed(&workspace, PaneSide::Left);
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    let before = workspace.project_places_snapshot(PaneSide::Left);
    assert_eq!(before.entries[0].label, "Alpha");
    std::fs::write(
        &file,
        b"version = 1\n\n[[place]]\nlabel = \"Alpha-from-the-watch\"\ntarget = \".\"\n",
    )
    .expect("rewrite");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut after = before.clone();
    while Instant::now() < deadline {
        after = workspace.project_places_snapshot(PaneSide::Left);
        if after.state.revision != before.state.revision
            && after.entries.first().map(|entry| entry.label.as_str())
                == Some("Alpha-from-the-watch")
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!(
        "listed .quickthorn watch did not publish the edit: revision {} -> {}, label {:?}",
        before.state.revision,
        after.state.revision,
        after.entries.first().map(|entry| entry.label.clone())
    );
}

#[cfg(any(windows, unix))]
#[test]
fn a_platform_mounted_quickthorn_directory_publishes_a_watched_places_edit() {
    let root = tempfile::tempdir().expect("temp");
    let physical = root.path().join("physical");
    let quickthorn = physical.join(".quickthorn");
    std::fs::create_dir_all(&quickthorn).expect("quickthorn");
    let file = quickthorn.join("places.toml");
    std::fs::write(
        &file,
        b"version = 1\n\n[[place]]\nlabel = \"Alpha\"\ntarget = \".\"\n",
    )
    .expect("seed");
    std::fs::create_dir(root.path().join("start")).expect("start");
    let link = root.path().join("link");
    directory_link(&link, &physical);
    let listed = link.join(".quickthorn");
    let start = VPath::from_os_path(&root.path().join("start")).expect("start vpath");
    let quickthorn_path = VPath::from_os_path(&listed).expect("quickthorn vpath");
    let mut workspace = Workspace::new_with_clock(
        MountTable::platform_local(),
        start.clone(),
        start,
        Arc::new(quickthorn_core::SystemClock),
    )
    .expect("workspace");
    settle(&workspace);
    workspace
        .navigate(PaneSide::Left, quickthorn_path)
        .expect("list the junction quickthorn directory");
    wait_listed(&workspace, PaneSide::Left);
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_idle(&workspace);
    let before = workspace.project_places_snapshot(PaneSide::Left);
    assert_eq!(before.entries[0].label, "Alpha");
    std::fs::write(
        &file,
        b"version = 1\n\n[[place]]\nlabel = \"Alpha-from-the-watch\"\ntarget = \".\"\n",
    )
    .expect("rewrite");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut after = before.clone();
    while Instant::now() < deadline {
        after = workspace.project_places_snapshot(PaneSide::Left);
        if after.state.revision != before.state.revision
            && after.entries.first().map(|entry| entry.label.as_str())
                == Some("Alpha-from-the-watch")
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!(
        "platform watch did not publish the edit: revision {} -> {}, label {:?}, file {:?}",
        before.state.revision,
        after.state.revision,
        after.entries.first().map(|entry| entry.label.clone()),
        after.state.file
    );
}
