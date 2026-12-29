//! workspace-network-browser task 1.2: intentionally RED until route/worker wiring lands.
//! `locations.browse_network { pane }` is a proposed command contract.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_core::{build_registry, PaneSide, Workspace};
use quickthorn_platform::smb_network::{
    SmbBrowseResult, SmbCapabilities, SmbMountTarget, SmbNetwork, SmbNetworkError, SmbRequest,
};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::Duration;

fn workspace() -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            quickthorn_testkit::FakeVfs::builder()
                .dir("/")
                .file_with_content("/selected", b"keep me".to_vec())
                .build(),
        ),
    );
    Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace")
}

#[test]
fn network_catalogue_refuses_hidden_file_selection_commands() {
    let mut ws = workspace();
    let registry = build_registry().expect("registry");
    // A new Tab has no cursor. Wait for the fixture listing, then choose a real row.
    let tab = ws.column(PaneSide::Left).active();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !tab.file().expect("file fixture").session().is_complete()
        && std::time::Instant::now() < deadline
    {
        std::thread::yield_now();
    }
    assert!(
        tab.file().expect("file fixture").session().is_complete(),
        "fixture listing completes"
    );
    registry
        .dispatch(&mut ws, "cursor.first", json!(null))
        .expect("cursor");
    registry
        .dispatch(&mut ws, "select.toggle", json!(null))
        .expect("select");
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .selection()
            .len(),
        1
    );
    let file_tab = ws.column(PaneSide::Left).active().id();
    let selected = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .selection()
        .clone();

    // Browse network navigates in place (UX-17), so open it in a second tab
    // to observe that the original file tab's marks survive.
    ws.new_tab(PaneSide::Left).expect("second tab");
    registry
        .dispatch(&mut ws, "locations.browse_network", json!({"pane":"left"}))
        .expect("Network route must be reachable through production command dispatch");

    for (id, args) in [
        ("file.copy", json!({})),
        ("file.move", json!({})),
        ("file.trash", json!({})),
        ("file.clipboard_copy", json!(null)),
        ("view.open", json!({"path":"/selected"})),
        ("file.edit", json!({})),
    ] {
        let error = registry.dispatch(&mut ws, id, args).expect_err(id);
        assert!(
            error.to_string().to_lowercase().contains("file route"),
            "{id} must refuse because this is a catalogue, got {error}"
        );
    }
    let original = ws
        .column(PaneSide::Left)
        .tabs()
        .iter()
        .find(|tab| tab.id() == file_tab)
        .expect("original file tab retained");
    assert_eq!(
        original.file().expect("file fixture").selection(),
        &selected,
        "catalogue actions preserve file marks"
    );
    assert!(ws.viewer_session().is_none(), "no hidden viewer opens");
}

/// The timeout is a deadlock escape, not a performance assertion. Correctness is
/// whether the local command ran before this remote operation was released.
struct HeldBrowse {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    released: Arc<AtomicBool>,
}

impl SmbNetwork for HeldBrowse {
    fn capabilities(&self) -> SmbCapabilities {
        SmbCapabilities {
            browse: true,
            disconnect: false,
            reason: None,
        }
    }
    fn browse(&self, _: &str, _: &SmbRequest) -> Result<SmbBrowseResult, SmbNetworkError> {
        let _ = self.entered.send(());
        let _ = self
            .release
            .lock()
            .expect("release receiver")
            .recv_timeout(Duration::from_secs(10));
        self.released.store(true, Ordering::Release);
        Ok(SmbBrowseResult {
            shares: vec![],
            truncated: false,
        })
    }
    fn disconnect(&self, _: &SmbMountTarget, _: &SmbRequest) -> Result<(), SmbNetworkError> {
        Err(SmbNetworkError::Failed)
    }
}

#[test]
fn held_share_browse_does_not_hold_local_panel_commands() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (local_tx, local_rx) = mpsc::channel();
    let released = Arc::new(AtomicBool::new(false));
    let mut ws = workspace();
    ws.set_smb_network(Arc::new(HeldBrowse {
        entered: entered_tx,
        release: Mutex::new(release_rx),
        released: released.clone(),
    }));
    let worker = std::thread::spawn(move || {
        let registry = build_registry().expect("registry");
        let browse = registry.dispatch(
            &mut ws,
            "locations.browse_shares",
            json!({"host":"nas.example", "request_id":1}),
        );
        let switch = registry.dispatch(&mut ws, "panel.switch", json!(null));
        let before_release = !released.load(Ordering::Acquire);
        let _ = local_tx.send((browse, switch, before_release, ws.active_side()));
    });
    let entered = entered_rx.recv_timeout(Duration::from_secs(5));
    let local = local_rx.recv_timeout(Duration::from_secs(1));
    // Release and join before ANY assertions, including fixture failures.
    let _ = release_tx.send(());
    let joined = worker.join();
    let local = local.or_else(|_| local_rx.recv_timeout(Duration::from_secs(5)));
    assert!(
        entered.is_ok(),
        "production dispatch reaches injected browse service"
    );
    assert!(joined.is_ok(), "command worker exits after release");
    let (browse, switch, before_release, side) = local.expect("command outcomes");
    browse.expect("browse accepted");
    switch.expect("local command accepted");
    assert_eq!(
        side,
        PaneSide::Right,
        "local command performs its domain change"
    );
    assert!(
        before_release,
        "remote browse held the workspace until its service completed"
    );
}

// ---------------------------------------------------------------------------
// Task 2.2: file-only commands must refuse an ADDRESSED catalogue route before
// touching any state or submitting a job, while workspace actions stay usable.
// ---------------------------------------------------------------------------

/// Left pane: a real file listing with one marked file and a queue engine
/// attached. Right pane: a catalogue when `catalogue_on_the_right`, otherwise
/// an ordinary file listing — the control that proves each refusal below is
/// caused by the route and not by the fixture.
struct Panes {
    ws: Workspace,
    registry: quickthorn_core::Registry<Workspace>,
    keymap: quickthorn_core::Keymap,
    right_tab: quickthorn_api::TabId,
}

impl Panes {
    fn open(catalogue_on_the_right: bool) -> Self {
        let vfs = Arc::new(
            quickthorn_testkit::FakeVfs::builder()
                .dir("/")
                .dir("/left")
                .file_with_content("/left/alpha.txt", b"alpha".to_vec())
                .dir("/right")
                .build(),
        );
        let provider = Arc::clone(&vfs) as Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>;
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), Arc::clone(&provider));
        let mut ws = Workspace::new(
            mounts,
            VPath::parse("/left").expect("left"),
            VPath::parse("/right").expect("right"),
        )
        .expect("workspace");
        let engine = quickthorn_ops::Engine::new(provider, ws.job_event_sink());
        ws.attach_engine(Arc::new(engine));
        let registry = build_registry().expect("registry");
        let mut panes = Self {
            ws,
            registry,
            keymap: quickthorn_core::default_keymap().expect("keymap"),
            right_tab: quickthorn_api::TabId::new(1),
        };
        panes.wait(PaneSide::Left);
        panes.wait(PaneSide::Right);
        panes.exec("cursor.first", json!(null)).expect("cursor");
        panes
            .exec("cursor.down", json!(null))
            .expect("first content row");
        panes.exec("select.toggle", json!(null)).expect("select");
        assert_eq!(
            panes.marks().len(),
            1,
            "the fixture must start with exactly one marked source file"
        );
        if catalogue_on_the_right {
            panes
                .exec("locations.browse_network", json!({"pane":"right"}))
                .expect("catalogue on the right");
            assert!(
                panes.ws.column(PaneSide::Right).active().file().is_err(),
                "the right pane must be a catalogue route"
            );
        }
        panes.right_tab = panes.ws.column(PaneSide::Right).active().id();
        panes
    }

    fn wait(&self, side: PaneSide) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if self
                .ws
                .column(side)
                .active()
                .file()
                .expect("file route")
                .session()
                .is_complete()
            {
                return;
            }
            std::thread::yield_now();
        }
        panic!("the fixture listing never completed");
    }

    fn exec(&mut self, id: &str, args: serde_json::Value) -> quickthorn_core::Result<()> {
        self.registry.dispatch(&mut self.ws, id, args)
    }

    fn marks(&self) -> std::collections::HashSet<quickthorn_core::EntryId> {
        self.ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file route")
            .selection()
            .clone()
    }

    fn jobs(&mut self) -> Vec<quickthorn_api::JobInfo> {
        match quickthorn_core::handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            quickthorn_api::Query::Jobs,
        )
        .expect("jobs query")
        {
            quickthorn_api::QueryResult::Jobs(jobs) => jobs,
            other => panic!("expected jobs, got {other:?}"),
        }
    }

    fn import(
        &mut self,
        sources: Vec<String>,
    ) -> Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError> {
        quickthorn_core::handle_command(
            &mut self.ws,
            &self.registry,
            quickthorn_api::Command::ImportFiles {
                options: Default::default(),
                destination: quickthorn_api::FileDestination {
                    pane: PaneSide::Right,
                    tab: self.right_tab,
                    path: "/right".into(),
                    source_id: None,
                    row: None,
                },
                sources,
                intent: quickthorn_api::FileTransferIntent::Copy,
                conflict: quickthorn_api::ConflictPolicy::Fail,
                error: quickthorn_api::ErrorPolicy::default(),
            },
        )
    }
}

fn is_not_file_route(error: &quickthorn_core::CoreError) -> bool {
    matches!(error, quickthorn_core::CoreError::NotFileRoute)
}

/// Quick view previews the file under the cursor. Enabling it from a catalogue
/// route has no file to preview, so it must refuse instead of turning itself on
/// with an empty session. Disabling stays available from anywhere — a pane that
/// cannot turn the preview back off would trap the user.
#[test]
fn quick_view_cannot_be_enabled_from_a_catalogue_route() {
    let mut panes = Panes::open(true);
    panes
        .exec("panel.switch", json!(null))
        .expect("focus the catalogue");
    assert_eq!(panes.ws.active_side(), PaneSide::Right);

    let error = panes
        .exec("view.quick_toggle", json!(null))
        .expect_err("quick view must refuse a catalogue route");
    assert!(is_not_file_route(&error), "got {error}");
    assert!(
        !panes.ws.quick_view_enabled(),
        "a refused toggle must leave quick view exactly as it was"
    );

    // Control: the same command on the file pane enables it, and the catalogue
    // pane can still switch it back off.
    panes
        .exec("panel.switch", json!(null))
        .expect("focus the file pane");
    panes
        .exec("view.quick_toggle", json!(null))
        .expect("enable on a file route");
    assert!(panes.ws.quick_view_enabled());
    panes
        .exec("panel.switch", json!(null))
        .expect("focus the catalogue");
    panes
        .exec("view.quick_toggle", json!(null))
        .expect("disabling needs no file route");
    assert!(!panes.ws.quick_view_enabled());
}

/// `select.restore_previous` on a catalogue must say the route is wrong, not
/// invent a story about a missing snapshot — the frontend-api contract is a
/// typed not-file-route result for file-only work.
#[test]
fn restore_previous_selection_names_the_route_on_a_catalogue() {
    let mut panes = Panes::open(true);
    panes
        .exec("panel.switch", json!(null))
        .expect("focus the catalogue");
    let error = panes
        .exec("select.restore_previous", json!(null))
        .expect_err("a catalogue has no selection to restore");
    assert!(is_not_file_route(&error), "got {error}");

    // Control: a file route with no snapshot keeps its own typed reason.
    panes
        .exec("panel.switch", json!(null))
        .expect("focus the file pane");
    let error = panes
        .exec("select.restore_previous", json!(null))
        .expect_err("no snapshot on the file tab either");
    assert!(
        matches!(error, quickthorn_core::CoreError::RestoreUnavailable(_)),
        "file routes keep the snapshot reason, got {error}"
    );
}

/// F5 with the destination pane showing a catalogue: refused, and nothing
/// reaches the queue. The control run copies the identical marks to a file
/// pane, so the refusal cannot be an empty selection.
#[test]
fn copy_to_a_catalogue_destination_pane_queues_no_job() {
    let mut panes = Panes::open(true);
    let marks = panes.marks();
    let error = panes
        .exec("file.copy", json!(null))
        .expect_err("a catalogue is not a copy destination");
    assert!(is_not_file_route(&error), "got {error}");
    assert!(panes.jobs().is_empty(), "a refused copy submits no job");
    assert_eq!(panes.marks(), marks, "a refused copy touches no mark");

    let mut control = Panes::open(false);
    control
        .exec("file.copy", json!(null))
        .expect("file destination");
    assert_eq!(
        control.jobs().len(),
        1,
        "the same marks copy normally when the destination is a file route"
    );
}

/// Drag/drop and native Paste both arrive as `ImportFiles`. Addressing a
/// catalogue tab must refuse on the route before the sources are even parsed —
/// proven by the control, which reaches source validation and reports it.
#[test]
fn importing_onto_a_catalogue_tab_refuses_before_reading_sources() {
    let mut panes = Panes::open(true);
    let error = panes
        .import(vec!["/not/a/real/source".to_owned()])
        .expect_err("a catalogue tab is not a drop destination");
    assert_eq!(
        error.kind,
        quickthorn_api::ApiErrorKind::NotFileRoute,
        "got {error:?}"
    );
    assert!(panes.jobs().is_empty(), "a refused import submits no job");

    let mut control = Panes::open(false);
    let control_error = control
        .import(vec!["/not/a/real/source".to_owned()])
        .expect_err("the same sources are still invalid on a file route");
    assert_ne!(
        control_error.kind,
        quickthorn_api::ApiErrorKind::NotFileRoute,
        "a file destination must get past the route check and judge the sources"
    );
}

/// Viewer, editor, launchers, terminal context and the rename/create family all
/// read the addressed tab's file state. On a catalogue they refuse, open no
/// viewer, and leave the file pane's marks alone.
#[test]
fn file_tools_refuse_on_a_catalogue_tab_without_touching_file_state() {
    let mut panes = Panes::open(true);
    panes
        .exec("panel.switch", json!(null))
        .expect("focus the catalogue");
    let marks = panes.marks();
    for (id, args) in [
        ("file.open_with", json!(null)),
        ("file.open_system", json!(null)),
        ("file.activate", json!(null)),
        ("shell.open_terminal", json!(null)),
        ("file.properties", json!(null)),
        ("file.rename", json!({"name":"renamed.txt"})),
        ("file.mkdir", json!({"name":"made"})),
        ("file.create", json!({"name":"created.txt"})),
        ("file.pack", json!({"name":"packed"})),
        ("file.multi_rename.preview", json!({"pattern":"[N]"})),
        ("file.edit", json!({})),
        ("view.open", json!({"path":"/left/alpha.txt"})),
    ] {
        let error = panes.exec(id, args).expect_err(id);
        assert!(is_not_file_route(&error), "{id} got {error}");
    }
    assert!(
        panes.ws.viewer_session().is_none(),
        "no hidden viewer opens"
    );
    assert!(panes.jobs().is_empty(), "no refused tool submits a job");
    assert_eq!(panes.marks(), marks, "the file pane keeps its marks");
}

/// `panel.swap` exchanges two file paths. With a catalogue on one side it
/// refuses outright — the failure mode that matters is a half-done swap.
#[test]
fn swapping_panes_with_a_catalogue_leaves_both_panes_where_they_were() {
    let mut panes = Panes::open(true);
    let left = panes.ws.column(PaneSide::Left).active().route();
    let right = panes.ws.column(PaneSide::Right).active().route();
    let error = panes
        .exec("panel.swap", json!(null))
        .expect_err("a catalogue cannot be swapped as a path");
    assert!(is_not_file_route(&error), "got {error}");
    assert_eq!(panes.ws.column(PaneSide::Left).active().route(), left);
    assert_eq!(panes.ws.column(PaneSide::Right).active().route(), right);
}

/// Workspace-wide actions must stay usable while a catalogue is open: the queue
/// answers, Undo reaches the engine, settings load and the session saves both
/// routes.
#[test]
fn workspace_actions_stay_usable_while_a_catalogue_is_open() {
    let mut panes = Panes::open(true);
    panes
        .exec("queue.panel_open", json!(null))
        .expect("queue panel");
    panes
        .exec("ui.settings_open", json!(null))
        .expect("settings");
    panes
        .exec("file.undo", json!(null))
        .expect_err("nothing to undo yet, but the engine — not the route — decides");
    let snapshot = panes.ws.session_snapshot();
    let catalogue = &snapshot.right.tabs[snapshot.right.active_tab];
    assert!(
        matches!(catalogue.route, quickthorn_api::PaneRoute::Network { .. }),
        "session save keeps the catalogue route"
    );
    assert_eq!(
        snapshot.left.tabs[0].route.file_path(),
        Some("/left"),
        "session save keeps the file route"
    );
}
