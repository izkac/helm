//! Explicit file information must stay independent of navigation.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_api::{Command, PaneSide, Query, QueryResult};
use quickthorn_core::{build_registry, default_keymap, handle_command, handle_query, Workspace};
use quickthorn_platform::file_tools::{
    Application, Applications, FileMetadataProbe, FileToolError, InstalledApplication,
    NativeMetadata, OsFileMetadataProbe,
};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    },
};

/// The OS path a file export hands out for `path`: the same plain path, not
/// canonicalized, so an 8.3 short name survives. Exports drop `LocalProvider`'s
/// `\\?\` prefix wherever the plain form reaches the same file.
fn provider_os_path(path: &std::path::Path) -> std::path::PathBuf {
    path.to_path_buf()
}

#[derive(Default)]
struct RecordingApps {
    calls: Mutex<Vec<(Application, Vec<PathBuf>)>>,
}
impl Applications for RecordingApps {
    fn choices(
        &self,
        _: &[std::ffi::OsString],
    ) -> Result<Vec<InstalledApplication>, FileToolError> {
        Ok(vec![])
    }
    fn launch(&self, app: &Application, files: &[PathBuf]) -> Result<(), FileToolError> {
        self.calls
            .lock()
            .unwrap()
            .push((app.clone(), files.to_vec()));
        Ok(())
    }
}
struct BlockedProbe {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    calls: AtomicUsize,
}
impl FileMetadataProbe for BlockedProbe {
    fn inspect(&self, path: &Path) -> Result<NativeMetadata, FileToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
        OsFileMetadataProbe.inspect(path)
    }
}
struct ReleaseOnDrop(Option<mpsc::Sender<()>>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

fn local(root: &Path) -> Workspace {
    let path = VPath::from_os_path(root).unwrap();
    Workspace::new(MountTable::platform_local(), path.clone(), path).unwrap()
}

fn window(ws: &mut Workspace) -> quickthorn_api::WindowResult {
    let tab = ws.column(PaneSide::Left).active().id();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = handle_query(
            Some(ws),
            &build_registry().unwrap(),
            &default_keymap().unwrap(),
            Query::ListWindow {
                tab,
                offset: 0,
                len: 256,
            },
        )
        .unwrap();
        if let QueryResult::Window(window) = result {
            if window.complete {
                return window;
            }
        }
        assert!(Instant::now() < deadline, "listing did not complete");
        std::thread::yield_now();
    }
}

fn command(ws: &mut Workspace, value: Value) -> Value {
    let command: Command = serde_json::from_value(value).expect("file-tool command must be public");
    serde_json::to_value(handle_command(ws, &build_registry().unwrap(), command).unwrap()).unwrap()
}

/// The system can report the files a test has just made between the read and the
/// command. The command then asks for a fresh read, so give it one.
fn prepare(ws: &mut Workspace, purpose: &str) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let w = window(ws);
        let tab = ws.column(PaneSide::Left).active().id();
        let content = w
            .rows
            .iter()
            .position(|row| !row.is_parent)
            .expect("a content row");
        let request: Command = serde_json::from_value(
            json!({"PrepareFileTool":{"source":{"source_id":w.source_id,"generation":w.generation,"pane":"left","tab":tab,"fallback_index":content},"purpose":purpose}}),
        )
        .expect("file-tool command must be public");
        match handle_command(ws, &build_registry().unwrap(), request) {
            Err(error)
                if matches!(
                    error.kind,
                    quickthorn_api::ApiErrorKind::CursorGenerationMismatch { .. }
                ) =>
            {
                assert!(Instant::now() < deadline, "the listing never settled");
            }
            response => {
                let response = serde_json::to_value(response.unwrap()).unwrap();
                return response["FileToolStarted"]["request_id"].as_u64().unwrap();
            }
        }
    }
}

fn poll(ws: &mut Workspace, id: u64) -> Value {
    let query =
        serde_json::from_value(json!({"FileTool":{"request_id":id,"offset":0,"len":256}})).unwrap();
    serde_json::to_value(
        handle_query(
            Some(ws),
            &build_registry().unwrap(),
            &default_keymap().unwrap(),
            query,
        )
        .unwrap(),
    )
    .unwrap()["FileTool"]
        .clone()
}

fn settle(ws: &mut Workspace, id: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = poll(ws, id);
        if result["state"] != "Pending" && result["state"] != "Launching" {
            return result;
        }
        assert!(Instant::now() < deadline, "file tool did not finish");
        std::thread::yield_now();
    }
}

#[test]
fn desktop_file_tools_properties_report_native_size_without_a_job() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("exact name.txt"), b"hello").unwrap();
    let path = VPath::from_os_path(root.path()).unwrap();
    let mut ws = Workspace::new(MountTable::platform_local(), path.clone(), path).unwrap();
    let id = prepare(&mut ws, "Properties");
    let result = settle(&mut ws, id);
    assert_eq!(result["state"], "Ready");
    assert_eq!(result["rows"][0]["file"]["name"], "exact name.txt");
    assert_eq!(result["rows"][0]["metadata"]["size"], 5);
    assert_eq!(result["rows"][0]["metadata"]["kind"], "File");
}

#[test]
fn desktop_file_tools_blocked_probe_does_not_block_navigation_or_admit_retries() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.txt"), b"hello").unwrap();
    let target = tempfile::tempdir().unwrap();
    let mut ws = local(root.path());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release = ReleaseOnDrop(Some(release_tx));
    let probe = Arc::new(BlockedProbe {
        entered: entered_tx,
        release: Mutex::new(release_rx),
        calls: AtomicUsize::new(0),
    });
    ws.set_file_tool_services(probe.clone(), Arc::new(RecordingApps::default()));
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0, "no eager probe");
    let id = prepare(&mut ws, "Properties");
    entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let before = window(&mut ws);
    command(&mut ws, json!({"CloseFileTool":{"request_id":id}}));
    let stale: Query =
        serde_json::from_value(json!({"FileTool":{"request_id":id,"offset":0,"len":256}})).unwrap();
    assert!(handle_query(
        Some(&mut ws),
        &build_registry().unwrap(),
        &default_keymap().unwrap(),
        stale
    )
    .is_err());
    let tab = ws.column(PaneSide::Left).active().id();
    for _ in 0..20 {
        let request = serde_json::from_value(json!({"PrepareFileTool":{"source":{"source_id":before.source_id,"generation":before.generation,"pane":"left","tab":tab,"fallback_index":0},"purpose":"Properties"}})).unwrap();
        assert!(handle_command(&mut ws, &build_registry().unwrap(), request).is_err());
    }
    // A timeout is only a deadlock watchdog: release is sent AFTER navigation,
    // so the actual assertion is ordering, not elapsed performance.
    let (done_tx, done_rx) = mpsc::channel();
    let destination = VPath::from_os_path(target.path()).unwrap();
    std::thread::spawn(move || {
        command(
            &mut ws,
            json!({"Navigate":{"path":destination.to_string()}}),
        );
        assert_eq!(window(&mut ws).total, 0);
        done_tx.send(ws).ok();
    });
    let _ws = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("navigation must finish before the probe is released");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    drop(release);
}

#[test]
fn desktop_file_tools_open_with_launches_capture_after_navigation_and_only_once() {
    let root = tempfile::tempdir().unwrap();
    let name = "quoted ' & $() ; ü.txt";
    std::fs::write(root.path().join(name), b"a").unwrap();
    let target = tempfile::tempdir().unwrap();
    std::fs::write(target.path().join("b.txt"), b"b").unwrap();
    let mut ws = local(root.path());
    let apps = Arc::new(RecordingApps::default());
    ws.set_file_tool_services(Arc::new(OsFileMetadataProbe), apps.clone());
    let id = prepare(&mut ws, "OpenWith");
    assert_eq!(settle(&mut ws, id)["state"], "Ready");
    command(
        &mut ws,
        json!({"Navigate":{"path":VPath::from_os_path(target.path()).unwrap().to_string()}}),
    );
    window(&mut ws);
    let launch = json!({"LaunchApplication":{"request_id":id,"application":{"Executable":{"path":"editor.exe"}}}});
    command(&mut ws, launch.clone());
    assert_eq!(settle(&mut ws, id)["state"], "Launched");
    assert_eq!(
        *apps.calls.lock().unwrap(),
        vec![(
            Application::Executable("editor.exe".into()),
            vec![provider_os_path(&root.path().join(name))]
        )]
    );
    assert!(handle_command(
        &mut ws,
        &build_registry().unwrap(),
        serde_json::from_value(launch).unwrap()
    )
    .is_err());
}

struct CountedVfs {
    inner: quickthorn_testkit::FakeVfs,
    lists: AtomicUsize,
    reads: AtomicUsize,
    metadata: AtomicUsize,
}
impl quickthorn_vfs::VfsProvider for CountedVfs {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.metadata.fetch_add(1, Ordering::SeqCst);
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read(path)
    }
}

#[test]
fn desktop_file_tools_remote_basic_metadata_needs_no_content_or_listing_reads() {
    let vfs = Arc::new(CountedVfs {
        inner: quickthorn_testkit::FakeVfs::builder()
            .dir("/")
            .file_with_content("/remote.txt", "remote")
            .build(),
        lists: AtomicUsize::new(0),
        reads: AtomicUsize::new(0),
        metadata: AtomicUsize::new(0),
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::parse("/").unwrap(), vfs.clone());
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/").unwrap(),
        VPath::parse("/").unwrap(),
    )
    .unwrap();
    window(&mut ws);
    while !ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    let lists = vfs.lists.load(Ordering::SeqCst);
    let stats = vfs.metadata.load(Ordering::SeqCst);
    let id = prepare(&mut ws, "Properties");
    let result = settle(&mut ws, id);
    assert_eq!(result["rows"][0]["metadata"]["size"], 6);
    assert!(result["rows"][0]["metadata"]["read_only"].is_null());
    assert_eq!(vfs.lists.load(Ordering::SeqCst), lists);
    assert_eq!(vfs.reads.load(Ordering::SeqCst), 0);
    assert_eq!(vfs.metadata.load(Ordering::SeqCst), stats + 1);
    let w = window(&mut ws);
    let tab = ws.column(PaneSide::Left).active().id();
    let open = serde_json::from_value(json!({"PrepareFileTool":{"source":{"source_id":w.source_id,"generation":w.generation,"pane":"left","tab":tab,"fallback_index":0},"purpose":"OpenWith"}})).unwrap();
    let error = handle_command(&mut ws, &build_registry().unwrap(), open).unwrap_err();
    assert!(error.reason.contains("local"));
    assert!(error.action.as_deref().unwrap().contains("copy"));
}

#[test]
fn desktop_file_tools_pages_are_bounded() {
    let root = tempfile::tempdir().unwrap();
    for n in 0..300 {
        std::fs::write(root.path().join(format!("file-{n:03}")), b"a").unwrap();
    }
    let mut ws = local(root.path());
    window(&mut ws);
    command(&mut ws, json!({"Execute":{"id":"select.all","args":null}}));
    let id = prepare(&mut ws, "Properties");
    let ready = settle(&mut ws, id);
    assert_eq!(ready["processed"], 300);
    assert_eq!(ready["rows"].as_array().unwrap().len(), 256);
    let query = serde_json::from_value(
        json!({"FileTool":{"request_id":id,"offset":256,"len":4294967295_u32}}),
    )
    .unwrap();
    let page = serde_json::to_value(
        handle_query(
            Some(&mut ws),
            &build_registry().unwrap(),
            &default_keymap().unwrap(),
            query,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(page["FileTool"]["rows"].as_array().unwrap().len(), 44);
}

struct LargeProbe;
impl FileMetadataProbe for LargeProbe {
    fn inspect(&self, path: &Path) -> Result<NativeMetadata, FileToolError> {
        let mut info = OsFileMetadataProbe.inspect(path)?;
        info.errors = vec!["\"".repeat(20_000); 8];
        info.link_target = Some("target".repeat(10_000));
        Ok(info)
    }
}

#[test]
fn desktop_file_tools_result_bytes_include_escaped_errors_and_link_targets() {
    let root = tempfile::tempdir().unwrap();
    for n in 0..100 {
        std::fs::write(root.path().join(format!("f{n:03}")), b"x").unwrap();
    }
    let mut ws = local(root.path());
    window(&mut ws);
    ws.set_file_tool_services(Arc::new(LargeProbe), Arc::new(RecordingApps::default()));
    command(&mut ws, json!({"Execute":{"id":"select.all","args":null}}));
    let id = prepare(&mut ws, "Properties");
    let result = settle(&mut ws, id);
    assert_eq!(result["state"], "Failed");
    assert!(result["processed"].as_u64().unwrap() < 100);
    assert!(serde_json::to_vec(&result).unwrap().len() <= quickthorn_api::MAX_FILE_HANDOFF_BYTES);
    assert!(result["rows"][0]["metadata"]["link_target"].is_null());
    for error in result["rows"][0]["errors"].as_array().unwrap() {
        assert!(error.as_str().unwrap().len() <= quickthorn_platform::file_tools::MAX_TEXT_BYTES);
    }
}

struct FullChannelProbe {
    reached: mpsc::Sender<()>,
    calls: AtomicUsize,
}
impl FileMetadataProbe for FullChannelProbe {
    fn inspect(&self, path: &Path) -> Result<NativeMetadata, FileToolError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 256 {
            self.reached.send(()).unwrap();
        }
        OsFileMetadataProbe.inspect(path)
    }
}

#[test]
fn desktop_file_tools_close_wakes_worker_waiting_to_publish_a_full_page() {
    let root = tempfile::tempdir().unwrap();
    for n in 0..300 {
        std::fs::write(root.path().join(format!("f{n:03}")), b"x").unwrap();
    }
    let mut ws = local(root.path());
    window(&mut ws);
    let (tx, rx) = mpsc::channel();
    let probe = Arc::new(FullChannelProbe {
        reached: tx,
        calls: AtomicUsize::new(0),
    });
    ws.set_file_tool_services(probe.clone(), Arc::new(RecordingApps::default()));
    command(&mut ws, json!({"Execute":{"id":"select.all","args":null}}));
    let id = prepare(&mut ws, "Properties");
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    command(&mut ws, json!({"CloseFileTool":{"request_id":id}}));
    let tab = ws.column(PaneSide::Left).active().id();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // Read again each time: a late report about the new files outdates the read.
        let w = window(&mut ws);
        let request: Command = serde_json::from_value(
            json!({"PrepareFileTool":{"source":{"source_id":w.source_id,"generation":w.generation,"pane":"left","tab":tab,"fallback_index":0},"purpose":"OpenWith"}}),
        )
        .unwrap();
        if handle_command(&mut ws, &build_registry().unwrap(), request).is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "closed receiver must release the blocked sender"
        );
        std::thread::yield_now();
    }
    assert_eq!(
        probe.calls.load(Ordering::SeqCst),
        257,
        "closed worker must not inspect remaining files"
    );
}

struct BlockedApplications {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    calls: AtomicUsize,
}
impl Applications for BlockedApplications {
    fn choices(
        &self,
        _: &[std::ffi::OsString],
    ) -> Result<Vec<InstalledApplication>, FileToolError> {
        Ok(vec![])
    }
    fn launch(&self, _: &Application, _: &[PathBuf]) -> Result<(), FileToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
        Ok(())
    }
}

#[test]
fn desktop_file_tools_blocked_launch_does_not_hold_workspace_and_close_invalidates_it() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"x").unwrap();
    let mut ws = local(root.path());
    let (tx, rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release = ReleaseOnDrop(Some(release_tx));
    let apps = Arc::new(BlockedApplications {
        entered: tx,
        release: Mutex::new(release_rx),
        calls: AtomicUsize::new(0),
    });
    ws.set_file_tool_services(Arc::new(OsFileMetadataProbe), apps.clone());
    let id = prepare(&mut ws, "OpenWith");
    settle(&mut ws, id);
    command(
        &mut ws,
        json!({"LaunchApplication":{"request_id":id,"application":{"Executable":{"path":"editor.exe"}}}}),
    );
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(poll(&mut ws, id)["state"], "Launching");
    assert_eq!(window(&mut ws).total, 1);
    command(&mut ws, json!({"CloseFileTool":{"request_id":id}}));
    assert_eq!(apps.calls.load(Ordering::SeqCst), 1);
    drop(release);
}

struct TooManyApplications;
impl Applications for TooManyApplications {
    fn choices(
        &self,
        _: &[std::ffi::OsString],
    ) -> Result<Vec<InstalledApplication>, FileToolError> {
        Ok((0..65)
            .map(|i| InstalledApplication {
                id: i.to_string(),
                name: "app".into(),
            })
            .collect())
    }
    fn launch(&self, _: &Application, _: &[PathBuf]) -> Result<(), FileToolError> {
        panic!("oversized choices must never launch")
    }
}

#[test]
fn desktop_file_tools_caps_application_choices_and_rejects_old_source_identity() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a"), b"x").unwrap();
    let mut ws = local(root.path());
    ws.set_file_tool_services(Arc::new(OsFileMetadataProbe), Arc::new(TooManyApplications));
    let id = prepare(&mut ws, "OpenWith");
    let result = settle(&mut ws, id);
    assert_eq!(result["state"], "Failed");
    assert!(result["applications"].as_array().unwrap().is_empty());
    let w = window(&mut ws);
    let tab = ws.column(PaneSide::Left).active().id();
    let stale=serde_json::from_value(json!({"PrepareFileTool":{"source":{"source_id":0,"generation":w.generation,"pane":"left","tab":tab,"fallback_index":0},"purpose":"Properties"}})).unwrap();
    assert!(handle_command(&mut ws, &build_registry().unwrap(), stale).is_err());
}

struct LongNativeVfs {
    inner: quickthorn_testkit::FakeVfs,
    prefix: PathBuf,
}
impl quickthorn_vfs::VfsProvider for LongNativeVfs {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.inner.metadata(path)
    }
    fn project_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<PathBuf> {
        Ok(self
            .prefix
            .join(path.segments().last().unwrap().as_os_str()))
    }
    fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<PathBuf> {
        self.project_os_path(path)
    }
}
struct EscapedApplicationErrors;
impl Applications for EscapedApplicationErrors {
    fn choices(
        &self,
        _: &[std::ffi::OsString],
    ) -> Result<Vec<InstalledApplication>, FileToolError> {
        Err(FileToolError("\u{1}".repeat(16_384)))
    }
    fn launch(&self, _: &Application, _: &[PathBuf]) -> Result<(), FileToolError> {
        Err(FileToolError("\u{1}".repeat(16_384)))
    }
}

#[test]
fn desktop_file_tools_byte_cap_includes_suggestion_and_launch_errors_together() {
    let mut builder = quickthorn_testkit::FakeVfs::builder().dir("/");
    for i in 0..256 {
        builder = builder.file_with_content(&format!("/f{i:03}"), "x");
    }
    let temp = tempfile::tempdir().unwrap();
    let provider = Arc::new(LongNativeVfs {
        inner: builder.build(),
        prefix: temp.path().join("x".repeat(32_000)),
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::parse("/").unwrap(), provider);
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/").unwrap(),
        VPath::parse("/").unwrap(),
    )
    .unwrap();
    ws.set_file_tool_services(
        Arc::new(OsFileMetadataProbe),
        Arc::new(EscapedApplicationErrors),
    );
    window(&mut ws);
    command(&mut ws, json!({"Execute":{"id":"select.all","args":null}}));
    let id = prepare(&mut ws, "OpenWith");
    let ready = settle(&mut ws, id);
    if ready["state"] == "Ready" {
        command(
            &mut ws,
            json!({"LaunchApplication":{"request_id":id,"application":{"Executable":{"path":"editor.exe"}}}}),
        );
    }
    let result = settle(&mut ws, id);
    assert_eq!(result["state"], "Failed");
    assert!(
        serde_json::to_vec(&result).unwrap().len() <= quickthorn_api::MAX_FILE_HANDOFF_BYTES,
        "all escaped errors and rows must fit one bounded response"
    );
}

struct RefusingProbe;
impl FileMetadataProbe for RefusingProbe {
    fn inspect(&self, path: &Path) -> Result<NativeMetadata, FileToolError> {
        if path.ends_with("a") {
            Err(FileToolError("file was removed".into()))
        } else {
            OsFileMetadataProbe.inspect(path)
        }
    }
}

#[test]
fn desktop_file_tools_per_file_errors_do_not_discard_successes() {
    let root = tempfile::tempdir().unwrap();
    for name in ["a", "b"] {
        std::fs::write(root.path().join(name), b"b").unwrap();
    }
    let mut ws = local(root.path());
    window(&mut ws);
    ws.set_file_tool_services(Arc::new(RefusingProbe), Arc::new(RecordingApps::default()));
    command(&mut ws, json!({"Execute":{"id":"select.all","args":null}}));
    let id = prepare(&mut ws, "Properties");
    let info = settle(&mut ws, id);
    assert!(info["rows"][0]["metadata"].is_null());
    assert_eq!(info["rows"][0]["errors"][0], "file was removed");
    assert_eq!(info["rows"][1]["metadata"]["size"], 1);
}
