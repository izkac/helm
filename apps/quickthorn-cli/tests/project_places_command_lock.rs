//! Public `execute_workspace_command` must hand a project open back unprobed.
#![allow(clippy::expect_used, clippy::panic)]
#![cfg(feature = "dev-fixtures")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderSearchArgs,
    FolderSearchSource, PaneSide, ProjectPlaceIdentity, ProjectPlacesStatus, QueryResult,
};
use quickthorn_core::Workspace;
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "condition was not reached");
}

#[test]
fn execute_workspace_command_releases_the_workspace_during_metadata_no_follow() {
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
        Workspace::new(mounts, path("/work/quickthorn/src"), path("/other")).expect("workspace");
    wait_until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .session()
            .is_complete()
            && workspace
                .column(PaneSide::Right)
                .active()
                .file()
                .expect("file tab")
                .session()
                .is_complete()
            && workspace.project_places_state(PaneSide::Left).status == ProjectPlacesStatus::Active
    });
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
        intent: "cli-off-lock".into(),
    };
    let command = Command::Execute {
        binding_chord: None,
        id: "folders.open".into(),
        args: serde_json::to_value(open_args).expect("args"),
    };
    let (rule, gate) = FaultRule::hang(OpKind::MetadataNoFollow);
    vfs.schedule(rule.on_path(&path("/work/quickthorn/docs")));
    let shared = Arc::new(Mutex::new(workspace));
    let worker_ws = Arc::clone(&shared);
    let worker = std::thread::spawn(move || {
        let ticket = {
            let mut workspace = worker_ws.lock().expect("workspace lock");
            match quickthorn_cli::execute_workspace_command(&mut workspace, command)
                .expect("prepare project open")
            {
                quickthorn_cli::ExecutedWorkspaceCommand::ProjectPlace(ticket) => ticket,
                quickthorn_cli::ExecutedWorkspaceCommand::Finished(result) => {
                    panic!("project open finished inside the borrow: {result:?}")
                }
            }
        };
        let probed = ticket.probe();
        let mut workspace = worker_ws.lock().expect("workspace lock");
        quickthorn_cli::commit_executed_project_place(&mut workspace, probed)
    });
    let _release = ReleaseOnDrop(gate.clone());
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "execute_workspace_command did not reach metadata_no_follow"
    );
    let mut workspace = shared.try_lock().expect(
        "execute_workspace_command kept the exclusive workspace borrow during metadata_no_follow",
    );
    workspace.set_active_side(PaneSide::Right);
    assert_eq!(workspace.active_side(), PaneSide::Right);
    drop(workspace);
    drop(_release);
    let started = worker
        .join()
        .expect("command thread")
        .expect("project open");
    let Some(QueryResult::FolderOpen(opened)) = started else {
        panic!("project open did not finish, got {started:?}");
    };
    assert_eq!(opened.intent, "cli-off-lock");
}

struct ReleaseOnDrop(HangGate);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}
