//! Workspace wiring for SFTP write caps and `file.copy` (phase-5 task 2.3).
//!
//! Engine cross-mount tests already prove MountedProvider Local↔SFTP copy.
//! This file locks the product path: `connect_sftp` mounts a real
//! `SftpProvider` with write advertised at the mount root, the engine shares
//! that mount table via [`Workspace::vfs_provider`], and `file.copy` submits
//! an ordinary Copy job (no SFTP special-case refusal).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, JobInfo, JobState, PaneSide, Query, QueryResult, TabId, WindowResult,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{LocalProvider, MountTable, SftpConnectOptions, VPath, VfsProvider};

const LOCAL_PAYLOAD: &[u8] = b"sftp-wiring-local-to-remote-v1";
const REMOTE_MARKER: &[u8] = b"sftp-wiring-remote-marker-v1";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn settled(info: &JobInfo) -> bool {
    info.state.is_terminal()
        || info.state == JobState::Paused
        || info.state == JobState::AwaitingDecision
}

fn read_bytes(vfs: &dyn VfsProvider, path: &str) -> Vec<u8> {
    vfs.read(&vp(path))
        .expect("read must open")
        .read_to_end()
        .expect("read must drain")
}

/// Local temp tree at `/local` plus fixture SFTP mounted via `connect_sftp`.
/// Engine is attached with [`Workspace::vfs_provider`] so the SFTP mount is
/// visible after connect — the same handoff CLI/desktop/TUI use.
struct WiringPanel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    vfs: Arc<dyn VfsProvider + Send + Sync>,
    remote_mount: VPath,
    _local: tempfile::TempDir,
    _server: FixtureServer,
}

impl WiringPanel {
    fn open() -> Self {
        let local = tempfile::tempdir().expect("local tempdir");
        let local_os = local.path().join("local");
        std::fs::create_dir(&local_os).expect("local pane dir");
        std::fs::write(local_os.join("from-local.bin"), LOCAL_PAYLOAD).expect("seed local");

        let server = FixtureServer::start(&[("from-remote.bin", FixtureNode::File(REMOTE_MARKER))]);

        let provider = Arc::new(LocalProvider::new(local.path().to_path_buf()));
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
        );

        let mut ws = Workspace::new(table, vp("/local"), vp("/local")).expect("workspace");
        // Shared mount table — not the LocalProvider Arc alone.
        let vfs = ws.vfs_provider();
        let engine = quickthorn_ops::Engine::new(Arc::clone(&vfs), ws.job_event_sink());
        ws.attach_engine(Arc::new(engine));

        let id = ws
            .connect_sftp(SftpConnectOptions {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: FIXTURE_USER.to_owned(),
                auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            })
            .expect("connect_sftp");

        let remote = ws
            .list_locations(false)
            .into_iter()
            .find(|l| l.id == id)
            .expect("remote location after connect");
        let remote_mount = VPath::from_os_path(&remote.root).expect("remote mount vpath");

        let caps = ws
            .mounted_provider()
            .capabilities_at(&remote_mount)
            .expect("capabilities at SFTP mount root");
        assert!(
            caps.write && caps.mkdir && caps.delete && caps.rename,
            "connect_sftp must mount a write-capable SftpProvider, got {caps:?}"
        );
        assert!(!caps.watch, "SFTP watch stays unsupported");

        ws.open_location(&id, PaneSide::Right)
            .expect("open remote on right");

        let mut panel = Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
            vfs,
            remote_mount,
            _local: local,
            _server: server,
        };
        panel.wait_listed();
        panel
    }

    fn ask(&mut self, query: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
            .expect("query must answer")
    }

    fn exec(&mut self, id: &str, args: serde_json::Value) {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
        .expect("command must dispatch");
    }

    fn tab(&mut self, pane: PaneSide) -> TabId {
        match self.ask(Query::Workspace) {
            QueryResult::Workspace(snapshot) => match pane {
                PaneSide::Left => snapshot.left.active_tab,
                PaneSide::Right => snapshot.right.active_tab,
            },
            other => panic!("expected Workspace, got {other:?}"),
        }
    }

    fn window(&mut self, pane: PaneSide) -> WindowResult {
        let tab = self.tab(pane);
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: u32::MAX,
        }) {
            QueryResult::Window(window) => window,
            other => panic!("expected Window, got {other:?}"),
        }
    }

    fn wait_listed(&mut self) {
        until("both panes listed", || {
            self.window(PaneSide::Left).complete && self.window(PaneSide::Right).complete
        });
    }

    fn focus(&mut self, pane: PaneSide, name: &str) {
        let index = self
            .window(pane)
            .rows
            .iter()
            .position(|row| row.name == name)
            .unwrap_or_else(|| panic!("`{name}` must be visible in {pane:?}"));
        self.exec("cursor.to", serde_json::json!({ "index": index }));
    }

    fn jobs(&mut self) -> Vec<JobInfo> {
        match self.ask(Query::Jobs) {
            QueryResult::Jobs(jobs) => jobs,
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    fn settle_completed(&mut self, verb: &str, expected_count: usize) {
        until("jobs settle", || self.jobs().iter().all(settled));
        let jobs = self.jobs();
        assert_eq!(
            jobs.len(),
            expected_count,
            "expected {expected_count} jobs, got {jobs:?}"
        );
        let job = jobs.last().expect("at least one job");
        assert_eq!(job.verb, verb);
        assert_eq!(
            job.state,
            JobState::Completed,
            "{verb} must complete cleanly, got {:?}",
            job.state
        );
    }
}

#[test]
fn connect_sftp_then_file_copy_local_to_sftp_through_shared_engine() {
    let mut panel = WiringPanel::open();

    // Left = local, right = SFTP. Active side is left; cursor on the payload.
    panel.focus(PaneSide::Left, "from-local.bin");
    panel.exec("file.copy", serde_json::Value::Null);
    panel.settle_completed("copy", 1);

    let mut dest = panel.remote_mount.clone();
    dest.push(quickthorn_vfs::VfsName::from("from-local.bin"));
    assert_eq!(
        read_bytes(panel.vfs.as_ref(), &dest.display()),
        LOCAL_PAYLOAD,
        "file.copy must land local bytes on the SFTP mount via the shared engine"
    );
}

#[test]
fn file_copy_sftp_to_local_through_shared_engine() {
    let mut panel = WiringPanel::open();

    panel.exec("panel.switch", serde_json::Value::Null);
    panel.focus(PaneSide::Right, "from-remote.bin");
    panel.exec("file.copy", serde_json::Value::Null);
    panel.settle_completed("copy", 1);

    assert_eq!(
        read_bytes(panel.vfs.as_ref(), "/local/from-remote.bin"),
        REMOTE_MARKER,
        "file.copy must land SFTP bytes on the local pane via the shared engine"
    );
}
