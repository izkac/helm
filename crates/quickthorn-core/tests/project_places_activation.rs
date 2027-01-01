//! Project-places task 5.3: activation re-resolves, then checks links.
#![allow(clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteRecord, FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderSearchArgs,
    FolderSearchSource, FolderWorkStatus, PaneSide, ProjectPlaceIdentity, ProjectPlaceProvenance,
    ProjectPlacesStatus,
};
use quickthorn_core::{favorite_local_target, CoreError, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, TargetKind, VPath, VfsError, VfsProvider};

const KEPT: &str = "keep.txt";

struct Place {
    label: String,
    target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PaneSnap {
    path: String,
    cursor: Option<String>,
    selected: BTreeSet<String>,
    history_back: usize,
    history_forward: usize,
    tabs: usize,
}

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn place(label: &str, target: &str) -> Place {
    Place {
        label: label.to_owned(),
        target: target.to_owned(),
    }
}

fn document(places: &[Place]) -> Vec<u8> {
    let mut text = String::from("version = 1\n");
    for place in places {
        text.push_str(&format!(
            "\n[[place]]\nlabel = \"{}\"\ntarget = \"{}\"\n",
            place.label, place.target
        ));
    }
    text.into_bytes()
}

fn local(builder: quickthorn_testkit::FakeVfsBuilder) -> Arc<FakeVfs> {
    Arc::new(builder.build().with_kind(ProviderKind::Local))
}

fn workspace_at(vfs: &Arc<FakeVfs>, left: &str, right: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new(mounts, path(left), path(right)).expect("workspace")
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

fn wait_active(workspace: &Workspace, side: PaneSide) {
    wait_listed(workspace, PaneSide::Left);
    wait_listed(workspace, PaneSide::Right);
    wait_until(|| workspace.project_places_state(side).status == ProjectPlacesStatus::Active);
    // The other pane looks for its own project at the same time; tests that count
    // provider calls must not start while it still does.
    for side in [PaneSide::Left, PaneSide::Right] {
        wait_until(|| workspace.project_places_state(side).status != ProjectPlacesStatus::Pending);
    }
}

fn place_id(workspace: &Workspace, side: PaneSide, target: &str) -> String {
    let context = workspace.capture_folder_context(Some(side));
    let window = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Project,
            context: Some(context.source),
            len: 50,
            ..Default::default()
        })
        .expect("project rows come from the cache");
    window
        .rows
        .into_iter()
        .find(|row| {
            row.project
                .as_ref()
                .is_some_and(|project| project.relative_target == target)
        })
        .expect("fixture place")
        .id
}

fn open_args(
    workspace: &Workspace,
    side: PaneSide,
    id: &str,
    mode: FolderOpenMode,
    intent: &str,
) -> FolderOpenArgs {
    let context = workspace.capture_folder_context(Some(side));
    FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: Some(ProjectPlaceIdentity(id.to_owned())),
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            path: None,
            source: FolderSearchSource::Project,
            context: Some(context.clone()),
            side: None,
        },
        context,
        mode,
        existing_tab: None,
        intent: intent.to_owned(),
    }
}

fn activate(
    workspace: &mut Workspace,
    side: PaneSide,
    id: &str,
    mode: FolderOpenMode,
    intent: &str,
) -> Result<quickthorn_api::FolderOpenResult, CoreError> {
    let args = open_args(workspace, side, id, mode, intent);
    let ticket = workspace
        .prepare_project_place_activation(args)?
        .expect("project place");
    let probed = ticket.probe();
    workspace.commit_project_place_activation(probed)
}

fn resolve_args(workspace: &Workspace, side: PaneSide, id: &str) -> FolderResolveArgs {
    let open = open_args(workspace, side, id, FolderOpenMode::Current, "pick");
    open.destination
}

fn mark(workspace: &mut Workspace, side: PaneSide, name: &str) {
    wait_listed(workspace, side);
    let id = {
        let file = workspace.column(side).active().file().expect("file tab");
        let (ids, _) = file
            .session()
            .resolve_basenames(std::slice::from_ref(&name));
        ids.into_iter().next().flatten().expect("named row")
    };
    let file = workspace
        .column_mut(side)
        .active_mut()
        .file_mut()
        .expect("file tab");
    file.set_cursor(Some(id));
    file.selection_mut().insert(id);
}

fn snap(workspace: &Workspace, side: PaneSide) -> PaneSnap {
    let tab = workspace.column(side).active();
    let file = tab.file().expect("file tab");
    let cursor = file
        .cursor()
        .and_then(|id| file.session().entry(id).map(|row| row.name));
    let selected = file
        .selection()
        .iter()
        .filter_map(|id| file.session().entry(*id).map(|row| row.name))
        .collect();
    PaneSnap {
        path: file.path().display(),
        cursor,
        selected,
        history_back: tab.history().back().len(),
        history_forward: tab.history().forward().len(),
        tabs: workspace.column(side).tabs().len(),
    }
}

fn tab_path(workspace: &Workspace, side: PaneSide, tab: quickthorn_api::TabId) -> String {
    workspace
        .column(side)
        .tabs()
        .iter()
        .find(|candidate| candidate.id() == tab)
        .expect("original tab")
        .file()
        .expect("file tab")
        .path()
        .display()
}

fn settle(workspace: &mut Workspace, intent: &str) -> quickthorn_api::FolderOpenResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = workspace.folder_open_result(intent).expect("open result");
        if result.status != FolderWorkStatus::Pending {
            return result;
        }
        assert!(Instant::now() < deadline, "open stayed pending");
        std::thread::yield_now();
    }
}

fn probe(folder: &str) -> FaultRule {
    FaultRule::delay(OpKind::MetadataNoFollow, Duration::ZERO).on_path(&path(folder))
}

fn seen(vfs: &FakeVfs, folder: &str) -> u64 {
    let suffix = format!(" on {folder}");
    vfs.fault_reports()
        .into_iter()
        .filter(|report| report.rule.ends_with(&suffix))
        .map(|report| report.calls_seen)
        .sum()
}

fn standard_tree(
    target: &str,
    link_at: Option<usize>,
    missing: bool,
    file_leaf: bool,
) -> Arc<FakeVfs> {
    let segments: Vec<&str> = target
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let mut builder = FakeVfs::builder()
        .dir("/work")
        .dir("/work/quickthorn")
        .dir("/work/quickthorn/.quickthorn")
        .file_with_content(
            "/work/quickthorn/.quickthorn/places.toml",
            document(&[place("Chosen", target)]),
        )
        .dir("/work/quickthorn/src")
        .file("/work/quickthorn/src/keep.txt", 1)
        .dir("/other")
        .file("/other/other.txt", 1);
    let mut folder = String::from("/work/quickthorn");
    for (index, segment) in segments.iter().enumerate() {
        folder.push('/');
        folder.push_str(segment);
        let linked = link_at == Some(index);
        let last = index + 1 == segments.len();
        if linked {
            builder = builder.symlink(&folder, Some(TargetKind::Dir));
            break;
        }
        if last && missing {
            break;
        }
        if last && file_leaf {
            builder = builder.file(&folder, 1);
            break;
        }
        builder = builder.dir(&folder);
    }
    local(builder)
}

fn prepared(
    target: &str,
    link_at: Option<usize>,
    missing: bool,
    file_leaf: bool,
) -> (Arc<FakeVfs>, Workspace, String) {
    let vfs = standard_tree(target, link_at, missing, file_leaf);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_active(&workspace, PaneSide::Left);
    mark(&mut workspace, PaneSide::Left, KEPT);
    workspace.set_active_side(PaneSide::Left);
    let id = place_id(&workspace, PaneSide::Left, target);
    (vfs, workspace, id)
}

fn component_paths(root: &str, target: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut folder = root.to_owned();
    for segment in target
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
    {
        folder.push('/');
        folder.push_str(segment);
        paths.push(folder.clone());
    }
    paths
}

#[test]
fn each_destination_mode_keeps_the_source_selection_and_focus() {
    let target = "docs";
    let modes = [
        FolderOpenMode::Current,
        FolderOpenMode::NewTab,
        FolderOpenMode::Other,
        FolderOpenMode::OtherNewTab,
    ];
    for mode in modes {
        let (vfs, mut workspace, id) = prepared(target, None, false, false);
        let source_tab = workspace.column(PaneSide::Left).active().id();
        let source_before = snap(&workspace, PaneSide::Left);
        let other_before = snap(&workspace, PaneSide::Right);
        let intent = format!("open-{mode:?}");
        activate(&mut workspace, PaneSide::Left, &id, mode, &intent).expect("activation starts");
        let opened = settle(&mut workspace, &intent);
        assert_eq!(opened.status, FolderWorkStatus::Opened, "{mode:?}");
        wait_listed(&workspace, PaneSide::Left);
        wait_listed(&workspace, PaneSide::Right);
        let destination = format!("/work/quickthorn/{target}");
        match mode {
            FolderOpenMode::Current => {
                assert_eq!(snap(&workspace, PaneSide::Left).path, destination);
                assert_eq!(snap(&workspace, PaneSide::Right).path, other_before.path);
                assert_eq!(workspace.active_side(), PaneSide::Left);
            }
            FolderOpenMode::NewTab => {
                assert_eq!(
                    tab_path(&workspace, PaneSide::Left, source_tab),
                    source_before.path
                );
                assert_eq!(snap(&workspace, PaneSide::Left).path, destination);
                assert_eq!(snap(&workspace, PaneSide::Right), other_before);
                assert_eq!(workspace.active_side(), PaneSide::Left);
            }
            FolderOpenMode::Other | FolderOpenMode::OtherNewTab => {
                let source = snap(&workspace, PaneSide::Left);
                assert_eq!(source.path, source_before.path);
                assert_eq!(source.cursor, source_before.cursor);
                assert_eq!(source.selected, source_before.selected);
                assert_eq!(source.history_back, source_before.history_back);
                assert_eq!(source.tabs, source_before.tabs);
                assert_eq!(workspace.active_side(), PaneSide::Left);
                assert_eq!(snap(&workspace, PaneSide::Right).path, destination);
            }
            FolderOpenMode::SwitchTab => unreachable!("not a destination mode"),
        }
        let _ = vfs;
    }
}

#[test]
fn a_link_or_non_directory_at_each_depth_refuses_and_changes_nothing() {
    let segments = ["nest", "mid", "leaf"];
    let target = "nest/mid/leaf";
    let modes = [
        FolderOpenMode::Current,
        FolderOpenMode::NewTab,
        FolderOpenMode::Other,
        FolderOpenMode::OtherNewTab,
    ];
    for (depth, segment) in segments.iter().enumerate() {
        for mode in modes {
            let (vfs, mut workspace, id) = prepared(target, Some(depth), false, false);
            let paths = component_paths("/work/quickthorn", target);
            for folder in &paths {
                vfs.schedule(probe(folder));
            }
            vfs.schedule(probe("/work/quickthorn"));
            let before_left = snap(&workspace, PaneSide::Left);
            let before_right = snap(&workspace, PaneSide::Right);
            let focus = workspace.active_side();
            let intent = format!("link-{depth}-{mode:?}");
            let error = activate(&mut workspace, PaneSide::Left, &id, mode, &intent)
                .expect_err("a link is refused before navigation");
            assert!(
                matches!(error, CoreError::ProjectPlaceLinkRefused { segment: ref refused } if refused == segment),
                "{mode:?} depth {depth}: {error:?}"
            );
            assert_eq!(snap(&workspace, PaneSide::Left), before_left);
            assert_eq!(snap(&workspace, PaneSide::Right), before_right);
            assert_eq!(workspace.active_side(), focus);
            let probed = paths.iter().take(depth + 1).collect::<Vec<_>>();
            for folder in &probed {
                assert_eq!(seen(&vfs, folder), 1, "{folder}");
            }
            for folder in paths.iter().skip(depth + 1) {
                assert_eq!(seen(&vfs, folder), 0, "{folder}");
            }
            assert_eq!(
                seen(&vfs, "/work/quickthorn"),
                0,
                "the root itself is not probed"
            );
        }
    }
    let (vfs, mut workspace, id) = prepared(target, None, false, true);
    let paths = component_paths("/work/quickthorn", target);
    for folder in &paths {
        vfs.schedule(probe(folder));
    }
    let error = activate(
        &mut workspace,
        PaneSide::Left,
        &id,
        FolderOpenMode::Current,
        "file-leaf",
    )
    .expect_err("a file is not a folder");
    let leaf = segments[segments.len() - 1];
    assert!(
        matches!(error, CoreError::ProjectPlaceLinkRefused { ref segment } if segment == leaf),
        "{error:?}"
    );
    assert_eq!(seen(&vfs, paths.last().expect("leaf")), 1);
}

#[test]
fn a_missing_component_uses_the_existing_not_found_error() {
    let target = "nest/missing";
    let (vfs, mut workspace, id) = prepared(target, None, true, false);
    let paths = component_paths("/work/quickthorn", target);
    for folder in &paths {
        vfs.schedule(probe(folder));
    }
    let before = snap(&workspace, PaneSide::Left);
    let ordinary = vfs.call_count(OpKind::Metadata);
    let error = activate(
        &mut workspace,
        PaneSide::Left,
        &id,
        FolderOpenMode::Other,
        "missing",
    )
    .expect_err("missing folder");
    let missing = paths.last().expect("missing component").clone();
    assert!(
        matches!(error, CoreError::Vfs(VfsError::NotFound { ref path }) if path == &missing),
        "{error:?}"
    );
    assert_eq!(snap(&workspace, PaneSide::Left), before);
    assert_eq!(seen(&vfs, &missing), 1);
    assert_eq!(vfs.call_count(OpKind::Metadata), ordinary);
}

#[test]
fn a_root_reached_through_the_users_link_opens_the_logical_target() {
    let target = "docs";
    let root = "/home/me/work/quickthorn";
    let vfs = local(
        FakeVfs::builder()
            .dir("/home")
            .dir("/home/me")
            .symlink("/home/me/work", Some(TargetKind::Dir))
            .dir("/home/me/work/quickthorn")
            .dir("/home/me/work/quickthorn/.quickthorn")
            .file_with_content(
                "/home/me/work/quickthorn/.quickthorn/places.toml",
                document(&[place("Docs", target)]),
            )
            .dir("/home/me/work/quickthorn/docs")
            .dir("/home/me/work/quickthorn/src")
            .file("/home/me/work/quickthorn/src/keep.txt", 1)
            .dir("/other"),
    );
    let mut workspace = workspace_at(&vfs, "/home/me/work/quickthorn/src", "/other");
    wait_active(&workspace, PaneSide::Left);
    mark(&mut workspace, PaneSide::Left, KEPT);
    let id = place_id(&workspace, PaneSide::Left, target);
    vfs.schedule(probe("/home/me/work"));
    vfs.schedule(probe(root));
    let docs = format!("{root}/{target}");
    vfs.schedule(probe(&docs));
    let source = snap(&workspace, PaneSide::Left);
    activate(
        &mut workspace,
        PaneSide::Left,
        &id,
        FolderOpenMode::Other,
        "through-link",
    )
    .expect("root through a link is accepted");
    let opened = settle(&mut workspace, "through-link");
    assert_eq!(opened.status, FolderWorkStatus::Opened);
    wait_listed(&workspace, PaneSide::Right);
    assert_eq!(snap(&workspace, PaneSide::Right).path, docs);
    assert_eq!(snap(&workspace, PaneSide::Left).selected, source.selected);
    assert_eq!(workspace.active_side(), PaneSide::Left);
    assert_eq!(seen(&vfs, "/home/me/work"), 0);
    assert_eq!(seen(&vfs, root), 0);
    assert_eq!(seen(&vfs, &docs), 1);
}

#[test]
fn a_removed_place_is_stale_and_leaves_every_pane_alone() {
    let target = "docs";
    let vfs = standard_tree(target, None, false, false);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_active(&workspace, PaneSide::Left);
    mark(&mut workspace, PaneSide::Left, KEPT);
    let id = place_id(&workspace, PaneSide::Left, target);
    let replacement = document(&[place("Other", "src")]);
    let mut handle = vfs
        .write(
            &path("/work/quickthorn/.quickthorn/places.toml"),
            quickthorn_vfs::WriteOptions::default(),
        )
        .expect("rewrite places");
    handle.write(&replacement).expect("write bytes");
    handle.finish().expect("publish places");
    let before_left = snap(&workspace, PaneSide::Left);
    let before_right = snap(&workspace, PaneSide::Right);
    workspace.reload_project_places();
    wait_until(|| {
        let left = workspace.project_places_state(PaneSide::Left).status;
        let right = workspace.project_places_state(PaneSide::Right).status;
        left != ProjectPlacesStatus::Pending
            && right != ProjectPlacesStatus::Pending
            && place_id_if_present(&workspace, PaneSide::Left, target).is_none()
            && place_id_if_present(&workspace, PaneSide::Left, "src").is_some()
    });
    let strict_before = vfs.call_count(OpKind::MetadataNoFollow);
    for mode in [
        FolderOpenMode::Current,
        FolderOpenMode::NewTab,
        FolderOpenMode::Other,
        FolderOpenMode::OtherNewTab,
    ] {
        let intent = format!("stale-{mode:?}");
        let error = activate(&mut workspace, PaneSide::Left, &id, mode, &intent)
            .expect_err("removed place");
        assert!(
            matches!(error, CoreError::ProjectPlaceStale),
            "{mode:?}: {error:?}"
        );
    }
    assert_eq!(snap(&workspace, PaneSide::Left), before_left);
    assert_eq!(snap(&workspace, PaneSide::Right), before_right);
    assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), strict_before);
}

fn place_id_if_present(workspace: &Workspace, side: PaneSide, target: &str) -> Option<String> {
    let context = workspace.capture_folder_context(Some(side));
    let window = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Project,
            context: Some(context.source),
            len: 50,
            ..Default::default()
        })
        .expect("cache query");
    window.rows.into_iter().find_map(|row| {
        row.project
            .filter(|project| project.relative_target == target)
            .map(|_| row.id)
    })
}

#[test]
fn pick_only_returns_provenance_and_makes_no_provider_call() {
    let target = "docs";
    let root = "/work/quickthorn";
    let (vfs, workspace, id) = prepared(target, None, false, false);
    let before = vfs.call_count(OpKind::MetadataNoFollow);
    let ordinary = vfs.call_count(OpKind::Metadata);
    let reads = vfs.call_count(OpKind::ReadBoundedNoFollow);
    let writes = vfs.call_count(OpKind::Write) + vfs.call_count(OpKind::WriteChunk);
    let left = snap(&workspace, PaneSide::Left);
    let right = snap(&workspace, PaneSide::Right);
    let resolved = workspace
        .resolve_folder_destination(resolve_args(&workspace, PaneSide::Left, &id))
        .expect("pick-only");
    let project = resolved.project.as_ref().expect("provenance");
    assert_eq!(
        project,
        &ProjectPlaceProvenance {
            project_root: quickthorn_api::VPathRepr::new(root),
            relative_target: target.to_owned(),
        }
    );
    assert_eq!(
        resolved.target,
        favorite_local_target(&path(&format!("{root}/{target}")))
    );
    assert_eq!(resolved.source, FolderSearchSource::Project);
    assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), before);
    assert_eq!(vfs.call_count(OpKind::Metadata), ordinary);
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), reads);
    assert_eq!(
        vfs.call_count(OpKind::Write) + vfs.call_count(OpKind::WriteChunk),
        writes
    );
    assert_eq!(snap(&workspace, PaneSide::Left), left);
    assert_eq!(snap(&workspace, PaneSide::Right), right);
    let docs = format!("{root}/{target}");
    vfs.schedule(probe(&docs));
    vfs.schedule(probe(root));
    workspace
        .verify_project_place(&resolved)
        .expect("separate check");
    assert_eq!(seen(&vfs, &docs), 1);
    assert_eq!(seen(&vfs, root), 0);
    assert_eq!(snap(&workspace, PaneSide::Left), left);
    assert_eq!(snap(&workspace, PaneSide::Right), right);
}

#[test]
fn the_separate_verification_call_refuses_a_link_without_navigation() {
    let target = "docs";
    let (vfs, workspace, id) = prepared(target, Some(0), false, false);
    let left = snap(&workspace, PaneSide::Left);
    let right = snap(&workspace, PaneSide::Right);
    let resolved = workspace
        .resolve_folder_destination(resolve_args(&workspace, PaneSide::Left, &id))
        .expect("pick-only");
    assert!(resolved.project.is_some(), "provenance");
    let link = format!("/work/quickthorn/{target}");
    vfs.schedule(probe(&link));
    vfs.schedule(probe("/work/quickthorn"));
    let error = workspace.verify_project_place(&resolved).expect_err("link");
    assert!(
        matches!(error, CoreError::ProjectPlaceLinkRefused { ref segment } if segment == target),
        "{error:?}"
    );
    assert_eq!(seen(&vfs, &link), 1);
    assert_eq!(seen(&vfs, "/work/quickthorn"), 0);
    assert_eq!(snap(&workspace, PaneSide::Left), left);
    assert_eq!(snap(&workspace, PaneSide::Right), right);
}

#[test]
fn the_full_target_is_checked_once_per_component_and_not_above_the_root() {
    let mut segments = Vec::new();
    let mut target = String::new();
    let mut builder = FakeVfs::builder()
        .dir("/work")
        .dir("/work/quickthorn")
        .dir("/work/quickthorn/.quickthorn")
        .dir("/work/quickthorn/src")
        .file("/work/quickthorn/src/keep.txt", 1)
        .dir("/other");
    let mut folder = String::from("/work/quickthorn");
    for index in 0..quickthorn_api::PROJECT_PLACES_MAX_TARGET_SEGMENTS {
        let name = format!("s{index}");
        if !target.is_empty() {
            target.push('/');
        }
        target.push_str(&name);
        folder.push('/');
        folder.push_str(&name);
        builder = builder.dir(&folder);
        segments.push(folder.clone());
    }
    builder = builder.file_with_content(
        "/work/quickthorn/.quickthorn/places.toml",
        document(&[place("Deep", &target)]),
    );
    let vfs = local(builder);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_active(&workspace, PaneSide::Left);
    let id = place_id(&workspace, PaneSide::Left, &target);
    vfs.schedule(probe("/work/quickthorn"));
    for folder in &segments {
        vfs.schedule(probe(folder));
    }
    activate(
        &mut workspace,
        PaneSide::Left,
        &id,
        FolderOpenMode::Current,
        "deep",
    )
    .expect("every component is a directory");
    let opened = settle(&mut workspace, "deep");
    assert_eq!(opened.status, FolderWorkStatus::Opened);
    assert_eq!(seen(&vfs, "/work/quickthorn"), 0);
    for folder in &segments {
        assert_eq!(seen(&vfs, folder), 1, "{folder}");
    }
}

#[test]
fn the_link_walk_lets_another_workspace_use_finish_during_metadata_no_follow() {
    let target = "docs";
    let (vfs, workspace, id) = prepared(target, None, false, false);
    let (rule, gate) = FaultRule::hang(OpKind::MetadataNoFollow);
    vfs.schedule(rule.on_path(&path(&format!("/work/quickthorn/{target}"))));
    let args = open_args(
        &workspace,
        PaneSide::Left,
        &id,
        FolderOpenMode::Current,
        "off-lock",
    );
    let shared = Arc::new(Mutex::new(workspace));
    let worker_ws = Arc::clone(&shared);
    let worker = std::thread::spawn(move || {
        let ticket = {
            let mut guard = worker_ws.lock().expect("workspace lock");
            guard
                .prepare_project_place_activation(args)
                .expect("prepare")
                .expect("project place")
        };
        let probed = ticket.probe();
        let mut guard = worker_ws.lock().expect("workspace lock");
        guard.commit_project_place_activation(probed)
    });
    let _release = ReleaseOnDrop(gate.clone());
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "activation did not reach metadata_no_follow"
    );
    {
        let mut workspace = shared.try_lock().expect(
            "the link walk still holds the exclusive workspace borrow inside metadata_no_follow",
        );
        workspace.set_active_side(PaneSide::Right);
        assert_eq!(workspace.active_side(), PaneSide::Right);
    }
    drop(_release);
    let started = worker
        .join()
        .expect("activation thread")
        .expect("activation");
    assert_eq!(started.status, FolderWorkStatus::Pending);
    let mut workspace = shared.lock().expect("workspace lock");
    let opened = settle(&mut workspace, "off-lock");
    assert_eq!(opened.status, FolderWorkStatus::Opened);
    assert_eq!(seen(&vfs, &format!("/work/quickthorn/{target}")), 1);
}

#[test]
fn a_favorite_chosen_from_the_project_filter_resolves_as_that_favorite() {
    let vfs = local(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/quickthorn")
            .dir("/work/quickthorn/docs")
            .dir("/other"),
    );
    let mut workspace = workspace_at(&vfs, "/work/quickthorn", "/other");
    let target = favorite_local_target(&path("/work/quickthorn/docs"));
    let _store = attach_favorite(
        &mut workspace,
        FavoriteRecord::folder(
            "native-saved-docs",
            "Personal documentation",
            target.clone(),
        ),
    );
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let resolved = workspace
        .resolve_folder_destination(FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: Some("native-saved-docs".into()),
            target: None,
            path: None,
            source: FolderSearchSource::Project,
            context: Some(context),
            side: None,
        })
        .expect("a favorite opened from the Project filter is still that favorite");
    assert!(resolved.project.is_none());
    assert_eq!(resolved.target, target);
    assert_eq!(resolved.source, FolderSearchSource::Project);
}

fn attach_favorite(workspace: &mut Workspace, record: FavoriteRecord) -> tempfile::TempDir {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<quickthorn_api::FavoriteGroup>,
    }
    let dir = tempfile::tempdir().expect("favorites directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: vec![record],
            group: Vec::new(),
        })
        .expect("favorites document"),
    )
    .expect("seed favorites");
    workspace
        .attach_hotlist_store(store)
        .expect("attach favorites");
    dir
}

struct ReleaseOnDrop(HangGate);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}
