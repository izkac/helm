//! Missing T02–T08 frames and the three paint fixes, through TestBackend.

use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    Command, ConflictPolicy, ErrorPolicy, JobId, JobInfo, JobState, Query, QueryResult, ThemeChoice,
};
use quickthorn_core::{handle_query, Chord};
use quickthorn_ops::{Engine, JobRequest, JobSpec};
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use ratatui::backend::TestBackend;
use ratatui::style::Style;
use ratatui::Terminal;
use serde_json::{json, Value};

use super::{App, FeedOutcome};
use crate::theme::TuiTheme;
use crate::viewer::{ViewerInput, ViewerInputKind};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn render(app: &mut App, width: u16, height: u16) -> (u16, u16, String) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    app.render(&mut terminal).expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        if y > 0 {
            text.push('\n');
        }
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
    }
    (buffer.area.width, buffer.area.height, text)
}

fn push(frames: &mut Vec<Value>, screen: &str, state: &str, width: u16, height: u16, text: &str) {
    frames.push(json!({
        "screen": screen,
        "state": state,
        "size": {"width": width, "height": height},
        "text": text,
    }));
}

fn line_with<'a>(text: &'a str, needle: &str) -> &'a str {
    text.lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("missing {needle} in:\n{text}"))
}

fn before_on_line(text: &str, needle: &str) -> String {
    let line = line_with(text, needle);
    let index = line.find(needle).expect("needle");
    line[..index].to_string()
}

fn assert_trash_body_lines(trash: &str) {
    assert!(
        !trash.contains("\\n"),
        "trash body shows a visible backslash-n:\n{trash}"
    );
    let lines: Vec<&str> = trash.lines().collect();
    let target_at = lines
        .iter()
        .position(|line| line.trim_start().starts_with("Target:"))
        .expect("target");
    let reason_at = lines
        .iter()
        .position(|line| line.trim_start().starts_with("Reason:"))
        .unwrap_or_else(|| panic!("reason must start its own line:\n{trash}"));
    assert!(reason_at > target_at, "reason follows the target:\n{trash}");
    let mut target = String::new();
    let prompt_at = (target_at..reason_at)
        .find_map(|row| {
            target.push_str(lines[row].trim());
            target.ends_with("/alpha.txt").then_some(row + 1)
        })
        .unwrap_or_else(|| panic!("target path must be complete before the prompt:\n{trash}"));
    assert!(
        !target.contains("Recoverable"),
        "target and prompt share a row:\n{trash}"
    );
    let prompt: String = lines[prompt_at..reason_at]
        .iter()
        .map(|line| line.trim())
        .collect();
    assert!(
        prompt.contains("Recoverable from the OS trash")
            || prompt.to_lowercase().contains("permanently deleted"),
        "recoverable sentence on its own lines:\n{prompt}\n{trash}"
    );
    assert!(
        !prompt.contains("Target:") && !prompt.contains("Reason:"),
        "prompt stays between target and reason:\n{prompt}"
    );
}

fn size_visible_directory_style(app: &mut App) -> Style {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    app.render(&mut terminal).expect("draw");
    let buffer = terminal.backend().buffer();
    for y in 0..buffer.area.height {
        let width = 40.min(buffer.area.width);
        let mut left = String::new();
        for x in 0..width {
            left.push_str(buffer[(x, y)].symbol());
        }
        if left.contains("<DIR>") {
            if let Some(index) = left.find("docs/") {
                let x = u16::try_from(index + 4).expect("slash");
                return buffer[(x, y)].style();
            }
        }
    }
    panic!("size-visible docs/ missing");
}

fn queried_job(app: &App, id: JobId) -> JobInfo {
    match app
        .shell
        .with_workspace(|ws, reg, km| handle_query(Some(ws), reg, km, Query::Job { job: id }))
        .expect("job query")
    {
        QueryResult::Job(Some(info)) => info,
        other => panic!("expected job {id}, got {other:?}"),
    }
}

fn wait_job(app: &App, id: JobId, pred: impl Fn(JobState) -> bool) -> JobInfo {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let info = queried_job(app, id);
        if pred(info.state) {
            return info;
        }
        assert!(
            Instant::now() < deadline,
            "job {id} stayed {:?}",
            info.state
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("vpath")
}

fn attach(app: &mut App, vfs: Arc<FakeVfs>) -> Arc<Engine> {
    let engine = Arc::new(
        Engine::new(vfs as Arc<dyn VfsProvider + Send + Sync>, |_| {}).with_max_concurrent(2),
    );
    app.shell
        .with_workspace_mut(|ws, _| ws.attach_engine(Arc::clone(&engine)));
    engine
}

struct Release(HangGate);
impl Drop for Release {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn focus_name(app: &mut App, name: &str) {
    let snapshot = app.workspace_snapshot().expect("workspace");
    let pane = if snapshot.active_side == quickthorn_api::PaneSide::Left {
        &snapshot.left
    } else {
        &snapshot.right
    };
    let tab = pane
        .tabs
        .iter()
        .find(|tab| tab.tab == pane.active_tab)
        .expect("active tab");
    let len = u32::try_from(tab.total.unwrap_or(1)).unwrap_or(1).max(1);
    let window = app
        .shell
        .with_workspace(|ws, reg, km| {
            super::query_list_window(
                ws,
                reg,
                km,
                pane.active_tab,
                &crate::window::WindowRequest { offset: 0, len },
            )
        })
        .expect("list window");
    let index = window
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| panic!("missing {name}"));
    app.execute_command("cursor.to", serde_json::json!({ "index": index }))
        .expect("cursor");
}

fn open_jobs(app: &mut App) {
    assert!(
        matches!(
            app.handle_chord(Chord::from_str("F2").expect("F2")),
            FeedOutcome::Executed { ref id } if id == "queue.panel_open"
        ),
        "jobs panel, mode {:?}",
        app.mode()
    );
}

fn workspace_frames(frames: &mut Vec<Value>) {
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("alpha.txt"), b"alpha-body\n").expect("alpha");
    std::fs::write(root.path().join("beta.txt"), b"beta-body\n").expect("beta");
    std::fs::write(root.path().join("gamma.txt"), b"gamma-body\n").expect("gamma");
    std::fs::create_dir(root.path().join("docs")).expect("docs");
    std::fs::create_dir(
        root.path()
            .join("a-very-long-directory-name-that-must-clip"),
    )
    .expect("long dir");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let command: Command = serde_json::from_value(json!({"UpdateSettings": {"theme": "light"}}))
        .expect("theme command");
    app.shell.dispatch_command(command).expect("apply daylight");
    let (width, height, text) = render(&mut app, 80, 24);
    push(frames, "T01", "directory-slash", width, height, &text);

    assert!(
        matches!(
            app.handle_chord(Chord::from_str("F7").expect("F7")),
            FeedOutcome::NeedsName { .. }
        ),
        "new folder"
    );
    let (width, height, dialog) = render(&mut app, 80, 24);
    push(frames, "T03", "new-folder", width, height, &dialog);
    app.handle_key(key(KeyCode::Esc));
    focus_name(&mut app, "alpha.txt");
    let trashed = app.handle_chord(Chord::from_str("F8").expect("F8"));
    assert!(
        matches!(trashed, FeedOutcome::NeedsConfirmation { ref id } if id == "file.trash"),
        "trash confirm {trashed:?}, mode {:?}",
        app.mode()
    );
    let (width, height, trash) = render(&mut app, 80, 24);
    push(frames, "T03", "trash", width, height, &trash);
}

fn jobs_frames(frames: &mut Vec<Value>) {
    frames.push(paused_frame());
    frames.push(recovered_frame());
    frames.push(history_frame());
    frames.push(calculating_frame());
}

fn paused_frame() -> Value {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/held.bin", vec![1, 2, 3, 4])
            .dir("/dst")
            .build(),
    );
    let (rule, gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(rule.on_path(&vp("/dst/held.bin")));
    let _release = Release(gate.clone());
    let engine = attach(&mut app, vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/held.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("paused copy");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    app.shell
        .dispatch_command(Command::PauseJob { job: id })
        .expect("pause");
    gate.release();
    assert_eq!(
        wait_job(&app, id, |state| state == JobState::Paused).state,
        JobState::Paused
    );
    open_jobs(&mut app);
    let (width, height, text) = render(&mut app, 120, 36);
    json!({
        "screen": "T02",
        "state": "paused",
        "size": {"width": width, "height": height},
        "text": text,
    })
}

fn recovered_frame() -> Value {
    let root = tempfile::tempdir().expect("root");
    let queue = root.path().join("queue");
    let source = root.path().join("copy-a.bin");
    let destination = root.path().join("dest");
    std::fs::create_dir(&destination).expect("dest");
    std::fs::write(&source, b"new").expect("source");
    std::fs::write(destination.join("copy-a.bin"), b"old").expect("existing");
    super::queued_recovery_fixture::paused_copy_jobs(
        &queue,
        std::slice::from_ref(&source),
        &destination,
    );
    let mut app = crate::test_support::open_isolated_app_with_queue(root.path(), &queue);
    assert_eq!(std::fs::read(&source).expect("unchanged source"), b"new");
    assert_eq!(
        std::fs::read(destination.join("copy-a.bin")).expect("unchanged target"),
        b"old"
    );
    open_jobs(&mut app);
    let (width, height, text) = render(&mut app, 120, 36);
    json!({
        "screen": "T02",
        "state": "recovered",
        "size": {"width": width, "height": height},
        "text": text,
    })
}

fn history_frame() -> Value {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/a.bin", b"a".to_vec())
            .file_with_content("/src/b.bin", b"b".to_vec())
            .file_with_content("/src/c.bin", b"c".to_vec())
            .dir("/dst")
            .dir("/fail")
            .build(),
    );
    let deny = || {
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "permission denied".into(),
            },
        )
    };
    vfs.schedule(deny().on_path(&vp("/dst/c.bin")));
    vfs.schedule(deny().on_path(&vp("/fail/a.bin")));
    let engine = attach(&mut app, vfs);
    let with_errors = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/a.bin"), vp("/src/b.bin"), vp("/src/c.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("continue copy");
    let failed = engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/src/a.bin")],
                    destination: vp("/fail"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("stop copy");
    assert_eq!(
        engine.wait(with_errors),
        Some(quickthorn_ops::JobState::CompletedWithErrors)
    );
    assert_eq!(engine.wait(failed), Some(quickthorn_ops::JobState::Failed));
    open_jobs(&mut app);
    app.handle_key(key(KeyCode::Tab));
    let (width, height, text) = render(&mut app, 120, 36);
    json!({
        "screen": "T02",
        "state": "history",
        "size": {"width": width, "height": height},
        "text": text,
    })
}

fn calculating_frame() -> Value {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/held.bin", b"held".to_vec())
            .dir("/dst")
            .build(),
    );
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(rule.on_path(&vp("/src/held.bin")));
    let _release = Release(gate.clone());
    let engine = attach(&mut app, vfs);
    let _id = engine
        .submit_deferred(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/held.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("deferred copy");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    open_jobs(&mut app);
    let (width, height, text) = render(&mut app, 120, 36);
    gate.release();
    json!({
        "screen": "T02",
        "state": "calculating",
        "size": {"width": width, "height": height},
        "text": text,
    })
}

fn viewer_frames(frames: &mut Vec<Value>) {
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("alpha.txt"), b"alpha-body\n").expect("alpha");
    let mut app = crate::test_support::open_isolated_app(root.path());
    assert!(
        matches!(
            app.handle_chord(Chord::from_str("Ctrl+Q").expect("Ctrl+Q")),
            FeedOutcome::Executed { ref id } if id == "view.quick_toggle"
        ),
        "quick view"
    );
    let (width, height, quick) = render(&mut app, 100, 24);
    push(frames, "T05", "quick-view", width, height, &quick);

    app.viewer_input = Some(ViewerInput {
        target: quickthorn_api::ViewTarget::QuickView,
        kind: ViewerInputKind::Search,
        draft: String::new(),
        match_case: false,
        regex: false,
        editing: false,
        error: None,
    });
    let (width, height, form) = render(&mut app, 100, 24);
    push(frames, "T05", "quick-view-form", width, height, &form);
    app.viewer_input = None;

    app.quick_view.as_mut().expect("quick view").content =
        super::QuickViewContent::Preview(Box::new(image_result()));
    let (width, height, image) = render(&mut app, 100, 24);
    push(frames, "T05", "image-metadata", width, height, &image);

    app.quick_view.as_mut().expect("quick view").content =
        super::QuickViewContent::Error("read failed".into());
    let (width, height, failure) = render(&mut app, 100, 24);
    push(frames, "T05", "read-failure", width, height, &failure);
}

fn image_result() -> quickthorn_api::ViewResult {
    use quickthorn_api::{ResolvedViewerMode, ViewImageFormat, ViewImageInfo, ViewPayload};
    quickthorn_api::ViewResult {
        path: quickthorn_api::VPathRepr::new("/fixture/photo.png"),
        mode: ResolvedViewerMode::Image,
        encoding: None,
        file_size: 321,
        search: None,
        navigation: None,
        payload: ViewPayload::Image(ViewImageInfo {
            format: ViewImageFormat::Png,
            width: 640,
            height: 480,
            preview: Some(vec![1, 2, 3]),
        }),
        document_kind: None,
        rich_preview: None,
    }
}

fn network_frames(frames: &mut Vec<Value>) {
    use quickthorn_platform::discovery::{
        DiscoveredService, DiscoveryError, DiscoverySnapshot, FakeDiscovery, SERVICE_TYPE_FTP,
        SERVICE_TYPE_SMB,
    };
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, SmbIdentity, VolumeKind,
    };

    let root = tempfile::tempdir().expect("root");
    let mount = root.path().join("mount");
    std::fs::create_dir(&mount).expect("mount");
    let mut app = crate::test_support::open_isolated_app(root.path());
    struct Probe(DriveSnapshot);
    impl DriveProbe for Probe {
        fn probe(&self) -> DriveSnapshot {
            self.0.clone()
        }
    }
    let entries = vec![DriveEntry {
        root: mount,
        label: "Storage".into(),
        kind: VolumeKind::Network,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: SmbIdentity::new("fixture-nas", "Storage"),
    }];
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_drive_cache(DriveCache::new(Box::new(Probe(DriveSnapshot {
            entries,
            errors: Vec::new(),
        }))));
        ws.set_smb_network(Arc::new(
            quickthorn_platform::smb_network::FakeSmbNetwork::new(),
        ));
        ws.list_locations(true);
    });
    let discovery = FakeDiscovery::scripted(vec![
        DiscoverySnapshot {
            services: vec![DiscoveredService {
                instance_name: "FTP advisory".into(),
                service_type: SERVICE_TYPE_FTP.into(),
                host: "ftp-fixture".into(),
                port: 21,
                txt: Default::default(),
            }],
            errors: vec![DiscoveryError::BrowseFailed {
                service_type: SERVICE_TYPE_SMB.into(),
                reason: "fixture SMB unavailable".into(),
            }],
        },
        DiscoverySnapshot::default(),
    ]);
    app.shell
        .with_workspace_mut(|ws, _| ws.set_discovery_probe(Arc::new(discovery)));
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane": "left"}),
    )
    .expect("network");
    let (width, height, mounted) = render(&mut app, 120, 36);
    push(frames, "T06", "mounted", width, height, &mounted);
    app.handle_key(key(KeyCode::Char('v')));
    app.handle_key(key(KeyCode::Char('r')));
    let deadline = Instant::now() + Duration::from_secs(5);
    let (width, height, nearby) = loop {
        let rendered = render(&mut app, 120, 36);
        if rendered.2.contains("Found nearby") || Instant::now() >= deadline {
            break rendered;
        }
        std::thread::yield_now();
    };
    push(frames, "T06", "found-nearby", width, height, &nearby);
}

fn settings_frame(frames: &mut Vec<Value>) {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app_with_settings(
        root.path(),
        "version = 1\n[tools]\neditor = \"\"\n",
    );
    app.open_settings().expect("settings");
    app.handle_key(key(KeyCode::Right));
    app.handle_key(key(KeyCode::Right));
    app.handle_key(key(KeyCode::Down));
    for ch in "vim;rm".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(ctrl('s'));
    let (width, height, text) = render(&mut app, 80, 24);
    push(frames, "T07", "invalid-editor", width, height, &text);
}

fn command_frames(frames: &mut Vec<Value>) {
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("alpha.txt"), b"alpha").expect("alpha");
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.open_palette().expect("commands");
    for ch in "qqqq".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let (width, height, empty) = render(&mut app, 80, 24);
    push(frames, "T08", "no-matching-commands", width, height, &empty);
    for _ in 0..4 {
        app.handle_key(key(KeyCode::Backspace));
    }
    for ch in "file.clipboard_copy".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Enter));
    let (width, height, error) = render(&mut app, 80, 24);
    push(frames, "T08", "execute-error", width, height, &error);
}

fn frame_text<'a>(frames: &'a [Value], screen: &str, state: &str) -> &'a str {
    frames
        .iter()
        .find(|frame| frame["screen"] == screen && frame["state"] == state)
        .unwrap_or_else(|| panic!("missing {screen} {state}"))["text"]
        .as_str()
        .expect("text")
}

#[test]
fn visual_8_4_records_missing_states_and_paint_fixes() {
    let mut frames = Vec::new();
    workspace_frames(&mut frames);
    jobs_frames(&mut frames);
    viewer_frames(&mut frames);
    network_frames(&mut frames);
    settings_frame(&mut frames);
    command_frames(&mut frames);

    let captures = tempfile::tempdir().expect("visual capture directory");
    let path = captures.path().join("visual-8.4.json");
    let body = json!({
        "task": "8.4-fixes",
        "harness": "ratatui TestBackend",
        "frames": frames,
    });
    std::fs::write(&path, serde_json::to_string_pretty(&body).expect("json")).expect("write");
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
    let frames = written["frames"].as_array().expect("frames");

    let image = frame_text(frames, "T05", "image-metadata");
    assert!(image.contains("Image metadata"), "{image}");
    let failure = frame_text(frames, "T05", "read-failure");
    assert!(failure.contains("ERROR:"), "{failure}");
    assert!(failure.contains("read failed"), "{failure}");

    let paused = frame_text(frames, "T02", "paused");
    assert!(paused.contains("Paused"), "{paused}");
    let recovered = frame_text(frames, "T02", "recovered");
    assert!(
        recovered.contains("Recovered: resume required"),
        "{recovered}"
    );
    let history = frame_text(frames, "T02", "history");
    assert!(
        history.contains("FAILED") || history.contains("Failed"),
        "{history}"
    );
    assert!(
        history.contains("DONE WITH ERRORS") || history.contains("CompletedWithErrors"),
        "{history}"
    );
    let calculating = frame_text(frames, "T02", "calculating");
    assert!(calculating.contains("Calculating"), "{calculating}");

    let mounted = frame_text(frames, "T06", "mounted");
    assert!(mounted.contains("Mounted"), "{mounted}");
    let nearby = frame_text(frames, "T06", "found-nearby");
    assert!(
        nearby.contains("Found nearby") || nearby.contains("Previously seen"),
        "{nearby}"
    );

    let editor = frame_text(frames, "T07", "invalid-editor");
    assert!(editor.contains("not a shell command"), "{editor}");

    let empty = frame_text(frames, "T08", "no-matching-commands");
    assert!(empty.contains("No matching commands"), "{empty}");
    let error = frame_text(frames, "T08", "execute-error");
    assert!(error.contains("Error:"), "{error}");

    let workspace = frame_text(frames, "T01", "directory-slash");
    assert!(workspace.contains("Size"), "{workspace}");
    let docs_left: String = line_with(workspace, "docs").chars().take(40).collect();
    assert!(
        docs_left.contains("docs/") && docs_left.contains("<DIR>"),
        "size column visible, directory name needs one slash: {docs_left}"
    );
    assert!(!docs_left.contains("//"), "{docs_left}");

    let dialog = frame_text(frames, "T03", "new-folder");
    assert!(
        before_on_line(dialog, "New folder").trim().is_empty(),
        "title row keeps a listing glyph:\n{dialog}"
    );
    assert!(
        before_on_line(dialog, "Target:").trim().is_empty(),
        "target row keeps a listing glyph:\n{dialog}"
    );
    let trash = frame_text(frames, "T03", "trash");
    assert!(
        trash.contains("Trash ") || trash.to_lowercase().contains("permanently deleted"),
        "{trash}"
    );
    assert!(
        before_on_line(trash, "Trash").trim().is_empty(),
        "trash title keeps a listing glyph:\n{trash}"
    );
    assert_trash_body_lines(trash);

    let quick = frame_text(frames, "T05", "quick-view");
    let form = frame_text(frames, "T05", "quick-view-form");
    assert!(!quick.contains("Closelose"), "{quick}");
    assert!(!quick.contains("Close close"), "{quick}");
    assert!(!form.contains("Closelose"), "{form}");
    assert!(!form.contains("Close close"), "{form}");
    assert!(
        quick.contains("Close") || quick.contains("close"),
        "one close word:\n{quick}"
    );

    let root = tempfile::tempdir().expect("style root");
    std::fs::create_dir(root.path().join("docs")).expect("docs");
    std::fs::write(root.path().join("alpha.txt"), b"a").expect("alpha");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let command: Command =
        serde_json::from_value(json!({"UpdateSettings": {"theme": "light"}})).expect("theme");
    app.shell.dispatch_command(command).expect("theme");
    // F90: visual_8_2 sets COLORTERM process-wide under the env lock, so the
    // draw and the expected theme must resolve colour depth under it too.
    let (slash, theme) = {
        let _guard = quickthorn_testkit::env::env_lock();
        let _colorterm = quickthorn_testkit::env::scoped_var("COLORTERM", None);
        (
            size_visible_directory_style(&mut app),
            TuiTheme::from_choice(ThemeChoice::Light),
        )
    };
    assert_eq!(
        slash.fg, theme.directory.fg,
        "directory name stays the directory role"
    );
    assert_eq!(
        slash.bg, theme.directory.bg,
        "directory name stays the directory role"
    );
}
