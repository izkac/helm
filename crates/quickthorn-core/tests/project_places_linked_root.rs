//! KF20: the chosen project root itself may be a directory link.
#![allow(clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{
    FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderSearchArgs, FolderSearchSource,
    FolderWorkStatus, PaneSide, ProjectPlaceIdentity, ProjectPlacesStatus,
};
use quickthorn_core::{CoreError, Tab, Workspace};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{
    Capabilities, FileType, ListOptions, ListingStream, LocalProvider, Metadata, MountTable,
    ProviderKind, TargetKind, VPath, VfsError, VfsProvider, WatchStream,
};

const ROOT: &str = "/chosen-project";
const SOURCE: &str = "/chosen-project/src";
const PLACES: &[u8] = b"version = 1\n[[place]]\nlabel = 'Root'\ntarget = '.'\n[[place]]\nlabel = 'Blocked'\ntarget = 'blocked'\n";
const MODES: [FolderOpenMode; 4] = [
    FolderOpenMode::Current,
    FolderOpenMode::NewTab,
    FolderOpenMode::Other,
    FolderOpenMode::OtherNewTab,
];

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "fixture did not settle");
}

fn workspace(provider: Arc<dyn VfsProvider + Send + Sync>) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let workspace = Workspace::new(mounts, path(SOURCE), path("/other")).expect("workspace");
    until(|| {
        [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
            workspace
                .column(side)
                .active()
                .file()
                .expect("file tab")
                .session()
                .is_complete()
        }) && workspace.project_places_state(PaneSide::Left).status == ProjectPlacesStatus::Active
            && workspace.project_places_state(PaneSide::Right).status == ProjectPlacesStatus::None
            && workspace.project_discovery_busy() == 0
    });
    workspace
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
        .expect("cached project query");
    let row = rows
        .rows
        .into_iter()
        .find(|row| {
            row.project
                .as_ref()
                .is_some_and(|place| place.relative_target == target)
        })
        .expect("offered place");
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
        intent: format!("linked-root-{target}-{mode:?}"),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct TabSnap {
    path: String,
    cursor: Option<String>,
    selected: BTreeSet<String>,
    back: String,
    forward: String,
}

fn snap(tab: &Tab) -> TabSnap {
    let file = tab.file().expect("file tab");
    TabSnap {
        path: file.path().display(),
        cursor: file
            .cursor()
            .and_then(|id| file.session().entry(id).map(|row| row.name)),
        selected: file
            .selection()
            .iter()
            .filter_map(|id| file.session().entry(*id).map(|row| row.name))
            .collect(),
        back: format!("{:?}", tab.history().back()),
        forward: format!("{:?}", tab.history().forward()),
    }
}

fn panes(workspace: &Workspace) -> [Vec<TabSnap>; 2] {
    [PaneSide::Left, PaneSide::Right]
        .map(|side| workspace.column(side).tabs().iter().map(snap).collect())
}

fn mark_source(workspace: &mut Workspace) {
    let file = workspace
        .column_mut(PaneSide::Left)
        .active_mut()
        .file_mut()
        .expect("source");
    let (ids, _) = file.session().resolve_basenames(&["keep.txt"]);
    let id = ids[0].expect("source witness");
    file.set_cursor(Some(id));
    file.selection_mut().insert(id);
}

// Observe real provider calls without changing its link or listing semantics.
struct ObservedLocal {
    inner: LocalProvider,
    strict: Mutex<Vec<VPath>>,
}

impl VfsProvider for ObservedLocal {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }
    fn metadata_no_follow(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.strict.lock().expect("strict calls").push(path.clone());
        self.inner.metadata_no_follow(path)
    }
    fn read_bounded_no_follow(
        &self,
        path: &VPath,
        limit: usize,
    ) -> quickthorn_vfs::Result<Vec<u8>> {
        self.inner.read_bounded_no_follow(path, limit)
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.inner.watch(path)
    }
}

fn directory_link(link: &std::path::Path, target: &std::path::Path) {
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("create junction")
        .status
        .success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("create directory symlink");
}

fn opens_linked_root(mode: FolderOpenMode) {
    let disk = tempfile::tempdir().expect("fixture directory");
    let physical = disk.path().join("physical");
    std::fs::create_dir_all(physical.join(".quickthorn")).expect("quickthorn directory");
    std::fs::create_dir(physical.join("src")).expect("source directory");
    std::fs::write(physical.join("src/keep.txt"), b"keep").expect("source witness");
    std::fs::write(physical.join("witness.txt"), b"root witness").expect("root witness");
    std::fs::write(physical.join(".quickthorn/places.toml"), PLACES).expect("places");
    std::fs::create_dir(disk.path().join("other")).expect("other pane");
    directory_link(&disk.path().join("chosen-project"), &physical);
    let provider = Arc::new(ObservedLocal {
        inner: LocalProvider::new(disk.path().to_owned()),
        strict: Mutex::new(Vec::new()),
    });
    assert!(matches!(
        provider
            .metadata(&path(ROOT))
            .expect("root metadata")
            .file_type,
        FileType::Symlink {
            target: Some(TargetKind::Dir)
        }
    ));
    let mut workspace = workspace(provider.clone());
    mark_source(&mut workspace);
    let source_tab = workspace.column(PaneSide::Left).active().id();
    let before = panes(&workspace);
    let open = args(&workspace, ".", mode);
    let intent = open.intent.clone();
    let strict_before = provider.strict.lock().expect("strict calls").clone();
    let ticket = workspace
        .prepare_project_place_activation(open)
        .expect("prepare")
        .expect("project ticket");
    let checked = ticket.probe();
    assert_eq!(
        *provider.strict.lock().expect("strict calls"),
        strict_before,
        "root-dot checks zero components, including the root itself"
    );
    workspace
        .commit_project_place_activation(checked)
        .expect("commit");
    let result = workspace
        .wait_folder_open(&intent, Duration::from_secs(5))
        .expect("completed receipt");
    assert_eq!(
        result.status,
        FolderWorkStatus::Opened,
        "KF20: {mode:?}: {result:?}"
    );
    let side = if matches!(mode, FolderOpenMode::Other | FolderOpenMode::OtherNewTab) {
        PaneSide::Right
    } else {
        PaneSide::Left
    };
    let file = workspace.column(side).active().file().expect("destination");
    assert_eq!(file.path(), &path(ROOT), "retain the chosen logical root");
    until(|| file.session().is_complete());
    let listing = file.query_window(0, 50);
    assert!(listing.complete, "the destination listing must complete");
    let names: BTreeSet<_> = listing.rows.iter().map(|row| row.name.as_str()).collect();
    let mut expected = BTreeSet::from(["..", "src", "witness.txt"]);
    // A leading dot hides a name on Unix only.
    if cfg!(windows) {
        expected.insert(".quickthorn");
    }
    assert_eq!(names, expected);
    assert_eq!(workspace.active_side(), PaneSide::Left);
    if mode != FolderOpenMode::Current {
        assert_eq!(
            snap(workspace.find_tab(source_tab).expect("original source tab")),
            before[0][0]
        );
    }
    let after = panes(&workspace);
    if matches!(mode, FolderOpenMode::Current | FolderOpenMode::NewTab) {
        assert_eq!(after[1], before[1]);
    } else {
        assert_eq!(after[0], before[0]);
    }
    for (index, side) in [PaneSide::Left, PaneSide::Right].into_iter().enumerate() {
        let adds_tab = matches!(mode, FolderOpenMode::NewTab | FolderOpenMode::OtherNewTab)
            && side
                == if mode == FolderOpenMode::NewTab {
                    PaneSide::Left
                } else {
                    PaneSide::Right
                };
        assert_eq!(
            after[index].len(),
            before[index].len() + usize::from(adds_tab)
        );
    }
    assert_eq!(
        std::fs::read(physical.join(".quickthorn/places.toml")).expect("places unchanged"),
        PLACES
    );
}

#[test]
fn root_directory_link_opens_in_current_tab() {
    opens_linked_root(FolderOpenMode::Current);
}
#[test]
fn root_directory_link_opens_in_new_tab() {
    opens_linked_root(FolderOpenMode::NewTab);
}
#[test]
fn root_directory_link_opens_in_other_pane() {
    opens_linked_root(FolderOpenMode::Other);
}
#[test]
fn root_directory_link_opens_in_other_new_tab() {
    opens_linked_root(FolderOpenMode::OtherNewTab);
}

fn fake_root(target: Option<TargetKind>) -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .symlink(ROOT, target)
            .dir(SOURCE)
            .file("/chosen-project/src/keep.txt", 1)
            .dir("/chosen-project/.quickthorn")
            .file_with_content("/chosen-project/.quickthorn/places.toml", PLACES)
            .symlink("/chosen-project/blocked", Some(TargetKind::Dir))
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    )
}

#[test]
fn linked_root_pick_is_io_free_and_below_root_link_still_refuses_every_mode() {
    for mode in MODES {
        let vfs = fake_root(Some(TargetKind::Dir));
        assert!(matches!(
            vfs.metadata(&path(ROOT)).expect("root node").file_type,
            FileType::Symlink {
                target: Some(TargetKind::Dir)
            }
        ));
        let mut workspace = workspace(vfs.clone());
        mark_source(&mut workspace);
        let before = panes(&workspace);
        let io = || {
            [
                OpKind::List,
                OpKind::Metadata,
                OpKind::MetadataNoFollow,
                OpKind::ReadBoundedNoFollow,
            ]
            .map(|op| vfs.call_count(op))
        };
        let calls = io();
        let root = args(&workspace, ".", mode);
        let picked = workspace
            .resolve_folder_destination(root.destination)
            .expect("pick only");
        let provenance = picked.project.as_ref().expect("project provenance");
        assert_eq!(provenance.project_root.as_str(), ROOT);
        assert_eq!(provenance.relative_target, ".");
        workspace
            .verify_project_place(&picked)
            .expect("separate root verification");
        assert_eq!(
            io(),
            calls,
            "root query, pick and verification perform zero I/O"
        );
        let open = args(&workspace, "blocked", mode);
        let ticket = workspace
            .prepare_project_place_activation(open)
            .expect("prepare")
            .expect("project ticket");
        let checked = ticket.probe();
        let error = workspace
            .commit_project_place_activation(checked)
            .expect_err("below-root link refused");
        assert!(
            matches!(error, CoreError::ProjectPlaceLinkRefused { ref segment } if segment == "blocked"),
            "{error:?}"
        );
        let mut expected = calls;
        expected[2] += 1;
        assert_eq!(io(), expected, "only the component below root is probed");
        assert_eq!(panes(&workspace), before);
        assert_eq!(workspace.active_side(), PaneSide::Left);
    }
}

#[test]
fn file_and_broken_root_links_never_become_valid_directory_roots() {
    for target in [Some(TargetKind::File), None] {
        for mode in MODES {
            let vfs = fake_root(target);
            let mut workspace = workspace(vfs);
            mark_source(&mut workspace);
            let before = panes(&workspace);
            let open = args(&workspace, ".", mode);
            let intent = open.intent.clone();
            let ticket = workspace
                .prepare_project_place_activation(open)
                .expect("prepare")
                .expect("project ticket");
            let checked = ticket.probe();
            workspace
                .commit_project_place_activation(checked)
                .expect("commit");
            let error = workspace
                .wait_folder_open(&intent, Duration::from_secs(5))
                .expect_err("completed refusal");
            let expected = CoreError::Vfs(VfsError::NotADirectory {
                path: ROOT.to_owned(),
            });
            assert_eq!(error, expected);
            let result = workspace
                .folder_open_result(&intent)
                .expect("failed receipt");
            assert_eq!(result.status, FolderWorkStatus::Failed);
            assert_eq!(result.error, Some(expected.into()), "{result:?}");
            assert_eq!(panes(&workspace), before);
            assert_eq!(workspace.active_side(), PaneSide::Left);
        }
    }
}
