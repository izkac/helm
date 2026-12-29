//! Final review I1: display spelling must never become an execution root.
#![cfg(any(unix, windows))]
#![allow(clippy::expect_used)]

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderSearchArgs,
    FolderSearchSource, FolderWorkStatus, PaneSide, ProjectPlaceIdentity, ProjectPlacesStatus,
    QueryResult,
};
use quickthorn_core::{build_registry, handle_command, CoreError, Workspace};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, TargetKind, VPath, VfsName};

const DOCUMENT: &[u8] = b"version = 1\n[[place]]\nlabel = 'Normal'\ntarget = 'normal'\n[[place]]\nlabel = 'Blocked'\ntarget = 'out/leaf'\n[[place]]\nlabel = 'Root'\ntarget = '.'\n";
const MODES: [FolderOpenMode; 4] = [
    FolderOpenMode::Current,
    FolderOpenMode::NewTab,
    FolderOpenMode::Other,
    FolderOpenMode::OtherNewTab,
];

fn native_root() -> VPath {
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[b'P' as u16, 0xd800, b'R' as u16])
    };
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'P', 0xff, b'R'])
    };
    VPath::from_segments(vec![VfsName::from("work"), VfsName::from(name)])
}

fn child(root: &VPath, relative: &str) -> VPath {
    quickthorn_core::project_places::append_target(root, relative).expect("literal child")
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "fixture did not settle");
}

struct Fixture {
    workspace: Workspace,
    root: VPath,
    real: Arc<FakeVfs>,
    display_sibling: Arc<FakeVfs>,
}

fn fixture(invalid: bool) -> Fixture {
    let root = native_root();
    let display = VPath::parse(&root.display()).expect("display-spelled sibling");
    assert_ne!(root, display, "I1 requires a non-round-tripping root");
    let real = Arc::new(
        FakeVfs::builder()
            .dir("/start")
            .file("/start/origin.txt", 1)
            .dir("/.quickthorn")
            .file("/.quickthorn/real-only.txt", 1)
            .file_with_content(
                "/.quickthorn/places.toml",
                if invalid { b"version = 2\n" } else { DOCUMENT },
            )
            .dir("/normal")
            .file("/normal/true-target.txt", 1)
            .symlink("/out", Some(TargetKind::Dir))
            .dir("/out/leaf")
            .file("/out/leaf/linked-target.txt", 1)
            .build()
            .with_kind(ProviderKind::Local),
    );
    let display_sibling = Arc::new(
        FakeVfs::builder()
            .dir("/normal")
            .file("/normal/wrong-target.txt", 1)
            .dir("/out")
            .dir("/out/leaf")
            .dir("/.quickthorn")
            .file("/.quickthorn/places.toml", 1)
            .file("/.quickthorn/display-only.txt", 1)
            .build()
            .with_kind(ProviderKind::Local),
    );
    let other = VPath::parse("/other").expect("other path");
    let mut mounts = MountTable::new();
    mounts.mount(root.clone(), real.clone());
    mounts.mount(display, display_sibling.clone());
    mounts.mount(
        other.clone(),
        Arc::new(FakeVfs::builder().file("/other.txt", 1).build()),
    );
    let mut workspace = Workspace::new(mounts, child(&root, "start"), other).expect("workspace");
    let status = if invalid {
        ProjectPlacesStatus::Invalid
    } else {
        ProjectPlacesStatus::Active
    };
    until(|| {
        workspace.project_places_state(PaneSide::Left).status == status
            && [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
                workspace
                    .column(side)
                    .active()
                    .file()
                    .expect("file")
                    .session()
                    .is_complete()
            })
    });
    let file = workspace
        .column_mut(PaneSide::Left)
        .active_mut()
        .file_mut()
        .expect("source");
    let (ids, _) = file.session().resolve_basenames(&["origin.txt"]);
    let id = ids.into_iter().next().flatten().expect("source witness");
    file.set_cursor(Some(id));
    file.selection_mut().insert(id);
    Fixture {
        workspace,
        root,
        real,
        display_sibling,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PaneSnapshot {
    path: VPath,
    cursor: Option<String>,
    selected: BTreeSet<String>,
    tabs: usize,
    back: usize,
    forward: usize,
}

fn snapshot(workspace: &Workspace) -> [PaneSnapshot; 2] {
    [PaneSide::Left, PaneSide::Right].map(|side| {
        let column = workspace.column(side);
        let tab = column.active();
        let file = tab.file().expect("file");
        PaneSnapshot {
            path: file.path().clone(),
            cursor: file
                .cursor()
                .and_then(|id| file.session().entry(id).map(|row| row.name)),
            selected: file
                .selection()
                .iter()
                .filter_map(|id| file.session().entry(*id).map(|row| row.name))
                .collect(),
            tabs: column.tabs().len(),
            back: tab.history().back().len(),
            forward: tab.history().forward().len(),
        }
    })
}

fn args(workspace: &Workspace, target: &str, mode: FolderOpenMode) -> FolderOpenArgs {
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let rows = workspace
        .folder_search(FolderSearchArgs {
            context: Some(context.source.clone()),
            source: FolderSearchSource::Project,
            ..Default::default()
        })
        .expect("cached query");
    let row = rows
        .rows
        .into_iter()
        .find(|row| {
            row.project
                .as_ref()
                .is_some_and(|p| p.relative_target == target)
        })
        .expect("place");
    FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: Some(ProjectPlaceIdentity(row.id)),
            context: Some(context.clone()),
            source: FolderSearchSource::Project,
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            path: None,
            side: None,
        },
        context,
        mode,
        existing_tab: None,
        intent: format!("I1-{target}-{mode:?}"),
    }
}

#[test]
fn native_root_activation_refuses_the_true_intermediate_link_in_every_mode() {
    for mode in MODES {
        let Fixture {
            mut workspace,
            real,
            display_sibling,
            ..
        } = fixture(false);
        let before = snapshot(&workspace);
        let probes = real.call_count(OpKind::MetadataNoFollow);
        let open = args(&workspace, "out/leaf", mode);
        let ticket = workspace
            .prepare_project_place_activation(open)
            .expect("prepare")
            .expect("ticket");
        let error = workspace
            .commit_project_place_activation(ticket.probe())
            .expect_err("I1: true root has an intermediate link");
        assert!(
            matches!(error, CoreError::ProjectPlaceLinkRefused { ref segment } if segment == "out"),
            "{error:?}"
        );
        assert_eq!(
            snapshot(&workspace),
            before,
            "all pane/selection/history state stays unchanged"
        );
        assert!(real.call_count(OpKind::MetadataNoFollow) > probes);
        assert_eq!(display_sibling.call_count(OpKind::MetadataNoFollow), 0);
    }
}

#[test]
fn normal_native_root_target_opens_with_checks_on_that_same_root_in_every_mode() {
    for mode in MODES {
        let Fixture {
            mut workspace,
            root,
            display_sibling,
            ..
        } = fixture(false);
        let open = args(&workspace, "normal", mode);
        let ticket = workspace
            .prepare_project_place_activation(open)
            .expect("prepare")
            .expect("ticket");
        let pending = workspace
            .commit_project_place_activation(ticket.probe())
            .expect("open");
        let done = workspace
            .wait_folder_open(&pending.intent, Duration::from_secs(5))
            .expect("settled");
        assert_eq!(done.status, FolderWorkStatus::Opened);
        let file = workspace
            .find_tab(done.tab.expect("tab"))
            .expect("opened tab")
            .file()
            .expect("file");
        assert_eq!(file.path(), &child(&root, "normal"));
        until(|| file.session().is_complete());
        assert!(file
            .query_window(0, 20)
            .rows
            .iter()
            .any(|row| row.name == "true-target.txt"));
        assert_eq!(
            display_sibling.call_count(OpKind::MetadataNoFollow),
            0,
            "I1: never probe the display-spelled sibling"
        );
    }
}

#[test]
fn separate_verification_refuses_the_native_roots_link_without_navigation() {
    let Fixture {
        workspace,
        display_sibling,
        ..
    } = fixture(false);
    let before = snapshot(&workspace);
    let picked = workspace
        .resolve_folder_destination(
            args(&workspace, "out/leaf", FolderOpenMode::Current).destination,
        )
        .expect("pick");
    let error = workspace
        .verify_project_place(&picked)
        .expect_err("I1: actual root link");
    assert!(
        matches!(error, CoreError::ProjectPlaceLinkRefused { ref segment } if segment == "out"),
        "{error:?}"
    );
    assert_eq!(snapshot(&workspace), before);
    assert_eq!(display_sibling.call_count(OpKind::MetadataNoFollow), 0);
}

#[test]
fn separate_verification_checks_native_target_and_root_dot_without_sibling_io() {
    for target in ["normal", "."] {
        let Fixture {
            workspace,
            real,
            display_sibling,
            ..
        } = fixture(false);
        let calls = real.call_count(OpKind::MetadataNoFollow);
        let picked = workspace
            .resolve_folder_destination(
                args(&workspace, target, FolderOpenMode::Current).destination,
            )
            .expect("pick");
        assert_eq!(
            real.call_count(OpKind::MetadataNoFollow),
            calls,
            "pick stays zero I/O"
        );
        workspace.verify_project_place(&picked).expect("check");
        assert_eq!(
            real.call_count(OpKind::MetadataNoFollow) - calls,
            u64::from(target != ".")
        );
        assert_eq!(display_sibling.call_count(OpKind::MetadataNoFollow), 0);
    }
}

#[test]
fn show_selects_the_true_native_project_file_even_when_invalid() {
    for invalid in [false, true] {
        let Fixture {
            mut workspace,
            root,
            display_sibling,
            ..
        } = fixture(invalid);
        let before = snapshot(&workspace);
        let context = workspace
            .capture_folder_context(Some(PaneSide::Left))
            .source;
        let result = handle_command(
            &mut workspace,
            &build_registry().expect("registry"),
            Command::Execute {
                id: "hotlist.project_show_file".into(),
                binding_chord: None,
                args: serde_json::json!({ "context": context }),
            },
        )
        .expect("Show");
        let pending = match result {
            Some(QueryResult::FolderOpen(receipt)) => Ok(receipt),
            other => Err(other),
        }
        .expect("typed receipt");
        let done = workspace
            .wait_folder_open(&pending.intent, Duration::from_secs(5))
            .expect("arrival");
        assert_eq!(done.status, FolderWorkStatus::Opened);
        let file = workspace
            .find_tab(done.tab.expect("tab"))
            .expect("shown tab")
            .file()
            .expect("file");
        assert_eq!(
            file.path(),
            &child(&root, ".quickthorn"),
            "I1: show the actual project file"
        );
        let window = file.query_window(0, 20);
        assert_eq!(
            window.rows[window.cursor_index.expect("cursor") as usize].name,
            "places.toml"
        );
        assert!(window.rows.iter().any(|row| row.name == "real-only.txt"));
        assert!(!window.rows.iter().any(|row| row.name == "display-only.txt"));
        assert_eq!(snapshot(&workspace)[1], before[1]);
        assert_eq!(display_sibling.call_count(OpKind::Metadata), 0);
        assert_eq!(display_sibling.call_count(OpKind::List), 0);
    }
}
