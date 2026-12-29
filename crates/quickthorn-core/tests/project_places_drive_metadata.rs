//! Regression: a place offered before drive metadata arrives must still open.
#![allow(clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{
    FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderSearchArgs, FolderSearchSource,
    FolderWorkStatus, PaneSide, ProjectPlaceIdentity, ProjectPlacesStatus,
};
use quickthorn_core::{CoreError, Workspace};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, VolumeKind,
};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, TargetKind, VPath};

const ROOT: &str = "/home/me/work/quickthorn";
const SOURCE: &str = "/home/me/work/quickthorn/src";

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

struct Probe(Arc<Mutex<DriveSnapshot>>);

impl DriveProbe for Probe {
    fn probe(&self) -> DriveSnapshot {
        self.0.lock().expect("drive snapshot").clone()
    }
}

fn snapshot(label: &str, kind: VolumeKind) -> DriveSnapshot {
    DriveSnapshot {
        entries: vec![DriveEntry {
            root: std::path::PathBuf::from("/home"),
            label: label.to_owned(),
            kind,
            media: MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        }],
        errors: Vec::new(),
    }
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "fixture did not settle");
}

fn listed(workspace: &Workspace, side: PaneSide) -> bool {
    workspace
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session()
        .is_complete()
}

fn fixture(drives: DriveCache) -> (Arc<FakeVfs>, Workspace) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/home")
            .dir("/home/me")
            .symlink("/home/me/work", Some(TargetKind::Dir))
            .dir(ROOT)
            .dir(SOURCE)
            .dir("/home/me/work/quickthorn/docs")
            .file("/home/me/work/quickthorn/docs/witness.txt", 1)
            .dir("/home/me/work/quickthorn/.quickthorn")
            .file_with_content(
                "/home/me/work/quickthorn/.quickthorn/places.toml",
                b"version = 1\n[[place]]\nlabel = 'Project root'\ntarget = '.'\n[[place]]\nlabel = 'Docs'\ntarget = 'docs'\n".to_vec(),
            )
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let workspace = Workspace::new_with_drives(mounts, path(SOURCE), path("/other"), drives)
        .expect("workspace");
    wait_until(|| {
        listed(&workspace, PaneSide::Left)
            && listed(&workspace, PaneSide::Right)
            && workspace.project_places_state(PaneSide::Left).status == ProjectPlacesStatus::Active
            && workspace.project_places_state(PaneSide::Right).status == ProjectPlacesStatus::None
            && workspace.project_discovery_busy() == 0
    });
    (vfs, workspace)
}

fn io(vfs: &FakeVfs) -> [u64; 5] {
    [
        OpKind::List,
        OpKind::Metadata,
        OpKind::Read,
        OpKind::MetadataNoFollow,
        OpKind::ReadBoundedNoFollow,
    ]
    .map(|op| vfs.call_count(op))
}

fn args(workspace: &Workspace, target: &str, mode: FolderOpenMode) -> FolderOpenArgs {
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let rows = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Project,
            context: Some(context.source.clone()),
            len: 50,
            ..Default::default()
        })
        .expect("cached query");
    let row = rows
        .rows
        .into_iter()
        .find(|row| {
            row.project
                .as_ref()
                .is_some_and(|place| place.relative_target == target)
        })
        .expect("offered project place");
    FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: Some(ProjectPlaceIdentity(row.id)),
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
        intent: "metadata-arrival".to_owned(),
    }
}

#[test]
fn offered_places_survive_drive_metadata_arrival_and_cosmetic_rename_in_all_modes() {
    for initial_label in [None, Some("Original disk")] {
        for target in [".", "docs"] {
            for mode in [
                FolderOpenMode::Current,
                FolderOpenMode::NewTab,
                FolderOpenMode::Other,
                FolderOpenMode::OtherNewTab,
            ] {
                let state = Arc::new(Mutex::new(snapshot("Renamed disk", VolumeKind::System)));
                let drives = DriveCache::new(Box::new(Probe(state.clone())));
                if let Some(label) = initial_label {
                    *state.lock().expect("drive snapshot") = snapshot(label, VolumeKind::System);
                    drives.read();
                }
                let (vfs, mut workspace) = fixture(drives.clone());
                let before = io(&vfs);
                let offered = args(&workspace, target, mode);
                assert_eq!(
                    io(&vfs),
                    before,
                    "offering a row must perform no provider I/O"
                );

                *state.lock().expect("drive snapshot") =
                    snapshot("Renamed disk", VolumeKind::System);
                drives.refresh();
                assert_eq!(
                    args(&workspace, target, mode),
                    offered,
                    "metadata must preserve the opaque ID and captured route"
                );
                let ticket = workspace.prepare_project_place_activation(offered)
                    .expect("the unchanged offered place must remain activatable after drive metadata changes")
                    .expect("project activation");
                assert_eq!(
                    io(&vfs),
                    before,
                    "query and activation preparation must only read caches"
                );
                let checked = ticket.probe();
                let mut after_probe = before;
                after_probe[3] += u64::from(target != ".");
                assert_eq!(io(&vfs), after_probe, "root-dot probes no components; docs probes only the child below the logical root");
                workspace
                    .commit_project_place_activation(checked)
                    .expect("commit activation");
                wait_until(|| {
                    workspace
                        .folder_open_result("metadata-arrival")
                        .is_ok_and(|result| result.status != FolderWorkStatus::Pending)
                });
                let result = workspace
                    .folder_open_result("metadata-arrival")
                    .expect("open receipt");
                assert_eq!(result.status, FolderWorkStatus::Opened);
                let side = if matches!(mode, FolderOpenMode::Other | FolderOpenMode::OtherNewTab) {
                    PaneSide::Right
                } else {
                    PaneSide::Left
                };
                wait_until(|| listed(&workspace, side));
                let file = workspace.column(side).active().file().expect("opened tab");
                let expected = if target == "." {
                    ROOT.to_owned()
                } else {
                    format!("{ROOT}/{target}")
                };
                assert_eq!(
                    file.path(),
                    &path(&expected),
                    "keep the user's logical path through the chosen link"
                );
                let witness = if target == "." { "docs" } else { "witness.txt" };
                assert!(
                    file.session().resolve_basenames(&[witness]).0[0].is_some(),
                    "opened listing must contain the domain witness"
                );
            }
        }
    }
}

#[test]
fn current_network_reclassification_refuses_an_offered_place_without_discovery_io() {
    let state = Arc::new(Mutex::new(snapshot("Same label", VolumeKind::Local)));
    let drives = DriveCache::new(Box::new(Probe(state.clone())));
    drives.read();
    let (vfs, mut workspace) = fixture(drives.clone());
    let offered = args(&workspace, ".", FolderOpenMode::Current);
    let before = io(&vfs);
    *state.lock().expect("drive snapshot") = snapshot("Same label", VolumeKind::Network);
    drives.refresh();
    let error = workspace
        .prepare_project_place_activation(offered)
        .err()
        .expect("network route must refuse activation");
    assert!(matches!(error, CoreError::ProjectPlaceStale), "{error:?}");
    assert_eq!(
        io(&vfs),
        before,
        "network refusal must not discover or probe"
    );
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("source tab")
            .path(),
        &path(SOURCE)
    );
    workspace
        .navigate(PaneSide::Left, path(ROOT))
        .expect("ordinary navigation");
    wait_until(|| {
        workspace.project_places_state(PaneSide::Left).status != ProjectPlacesStatus::Pending
    });
    assert_eq!(
        workspace.project_places_state(PaneSide::Left).status,
        ProjectPlacesStatus::NotApplicable
    );
    assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), before[3]);
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), before[4]);
}
