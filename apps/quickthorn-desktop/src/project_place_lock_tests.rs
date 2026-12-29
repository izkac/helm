//! Project activation must probe links after the shell mutex is released.
use super::dispatch;
use quickthorn_api::{
    Command, FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderSearchArgs,
    FolderSearchSource, PaneSide, ProjectPlaceIdentity,
};
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use std::sync::Arc;
use std::time::Duration;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

#[test]
fn folders_open_does_not_hold_the_shell_mutex_during_metadata_no_follow() {
    let root = tempfile::tempdir().expect("root");
    let stores = tempfile::tempdir().expect("stores");
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/quickthorn")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                b"version = 1\n\n[[place]]\nlabel = \"Docs\"\ntarget = \"docs\"\n",
            )
            .dir("/work/quickthorn/docs")
            .dir("/work/quickthorn/src")
            .file("/work/quickthorn/src/keep.txt", 1)
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let workspace =
        quickthorn_core::Workspace::new(mounts, path("/work/quickthorn/src"), path("/other"))
            .expect("workspace");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while workspace.project_places_state(PaneSide::Left).status
        != quickthorn_api::ProjectPlacesStatus::Active
        && std::time::Instant::now() < deadline
    {
        std::thread::yield_now();
    }
    assert_eq!(
        workspace.project_places_state(PaneSide::Left).status,
        quickthorn_api::ProjectPlacesStatus::Active
    );
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let id = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Project,
            context: Some(context.source.clone()),
            len: 50,
            ..Default::default()
        })
        .expect("project rows")
        .rows
        .into_iter()
        .find(|row| {
            row.project
                .as_ref()
                .is_some_and(|project| project.relative_target == "docs")
        })
        .expect("docs place")
        .id;
    let open_args = FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: Some(ProjectPlaceIdentity(id)),
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            path: None,
            source: FolderSearchSource::Project,
            context: Some(context.clone()),
            side: None,
        },
        context,
        mode: FolderOpenMode::Current,
        existing_tab: None,
        intent: "desktop-off-lock".into(),
    };
    let (rule, gate) = FaultRule::hang(OpKind::MetadataNoFollow);
    vfs.schedule(rule.on_path(&path("/work/quickthorn/docs")));
    state.with_workspace(|ws, _, _| *ws = workspace);
    let worker_state = Arc::clone(&state);
    let worker = std::thread::spawn(move || {
        dispatch(
            &worker_state,
            Command::Execute {
                binding_chord: None,
                id: "folders.open".into(),
                args: serde_json::to_value(open_args).expect("args"),
            },
        )
    });
    let _release = ReleaseOnDrop(gate.clone());
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "desktop activation did not reach metadata_no_follow"
    );
    let side = state.try_with_workspace(|ws| {
        ws.set_active_side(PaneSide::Right);
        ws.active_side()
    });
    assert_eq!(
        side,
        Some(PaneSide::Right),
        "the shell mutex stayed locked during metadata_no_follow"
    );
    drop(_release);
    let started = worker.join().expect("dispatch thread").expect("activation");
    assert!(started.is_some());
    let side_after = state.try_with_workspace(|ws| ws.active_side());
    assert_eq!(side_after, Some(PaneSide::Right));
}

struct ReleaseOnDrop(HangGate);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}
