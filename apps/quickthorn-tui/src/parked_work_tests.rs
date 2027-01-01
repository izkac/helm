#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use super::*;
use crossterm::event::{KeyCode, KeyEvent};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{VPath, VfsProvider};
use std::sync::Arc;

fn fixture() -> (
    crate::test_support::IsolatedApp,
    Arc<FakeVfs>,
    tempfile::TempDir,
) {
    let root = tempfile::tempdir().unwrap();
    let app = crate::test_support::open_isolated_app(root.path());
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file_with_content("/src/a", b"incoming payload")
            .file_with_content("/out/a", b"original occupant")
            .file_with_content("/out/occupied", b"second occupant")
            .build(),
    );
    let engine = Arc::new(quickthorn_ops::Engine::new(vfs.clone(), |_| {}));
    app.shell
        .with_workspace_mut(|ws, _| ws.attach_engine(engine));
    (app, vfs, root)
}
fn submit(app: &App, source: &str) -> JobId {
    match app
        .shell
        .dispatch_command(Command::SubmitJob {
            submission: quickthorn_api::JobSubmission::Copy {
                options: Default::default(),
                sources: vec![source.into()],
                destination: "/out".into(),
            },
            conflict: quickthorn_api::ConflictPolicy::Ask,
            error: quickthorn_api::ErrorPolicy::Ask,
        })
        .unwrap()
    {
        Some(QueryResult::JobQueued(id)) => id,
        other => panic!("{other:?}"),
    }
}
fn wait(app: &App, id: JobId, predicate: impl Fn(JobState) -> bool) -> JobInfo {
    for _ in quickthorn_testkit::tries() {
        let job = app.query_job(id).unwrap().unwrap();
        if predicate(job.state) {
            return job;
        }
        std::thread::yield_now();
    }
    panic!("job did not reach expected state: {:?}", app.query_job(id));
}
fn paint(app: &mut App) -> String {
    paint_size(app, 100, 32)
}
fn paint_size(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect()
}

fn wait_after(app: &App, id: JobId, generation: u64) -> JobInfo {
    for _ in quickthorn_testkit::tries() {
        let job = app.query_job(id).unwrap().unwrap();
        if job.state == JobState::AwaitingDecision && job.generation != generation {
            return job;
        }
        std::thread::yield_now();
    }
    panic!("new parked question never appeared");
}
fn key(app: &mut App, code: KeyCode) -> FeedOutcome {
    app.handle_key(KeyEvent::from(code))
}
fn read(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&VPath::parse(path).unwrap())
        .unwrap()
        .read_to_end()
        .unwrap()
}
fn explicitly_open(app: &mut App, id: JobId) {
    // Existing public queue route, followed by an actual selected Actions review.
    app.route_resolved_command("queue.panel_open".into(), serde_json::Value::Null);
    paint(app);
    if let UiMode::Jobs { selected, .. } = &mut app.mode {
        *selected = Some(id);
    }
    paint(app);
    key(app, KeyCode::Char('v'));
}

#[test]
fn parked_name_6_2_raw_name_recollision_and_exact_final_bytes() {
    let (mut app, vfs, _root) = fixture();
    let id = submit(&app, "/src/a");
    let first = wait(&app, id, |s| s == JobState::AwaitingDecision);
    paint(&mut app);
    explicitly_open(&mut app, id);
    key(&mut app, KeyCode::Char('n'));
    assert!(paint(&mut app).contains("Replacement name"));
    for ch in "occupied".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::Enter);
    let second = wait_after(&app, id, first.generation);
    assert_eq!(
        second.parked_on.as_ref().unwrap().target.as_str(),
        "/out/occupied"
    );
    assert_eq!(read(&vfs, "/out/a"), b"original occupant");
    assert_eq!(read(&vfs, "/out/occupied"), b"second occupant");
    explicitly_open(&mut app, id);
    key(&mut app, KeyCode::Char('n'));
    let raw = "  raw name  ";
    for ch in raw.chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    let text = paint(&mut app);
    assert!(!text.contains("Apply to all"));
    key(&mut app, KeyCode::Enter);
    assert_eq!(
        wait(&app, id, JobState::is_terminal).state,
        JobState::Completed
    );
    assert_eq!(read(&vfs, &format!("/out/{raw}")), b"incoming payload");
    assert_eq!(read(&vfs, "/src/a"), b"incoming payload");
    assert_eq!(read(&vfs, "/out/a"), b"original occupant");
    assert_eq!(read(&vfs, "/out/occupied"), b"second occupant");
}

#[test]
fn parked_name_6_2_engine_unavailable_collision_choices_have_no_control() {
    let root = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(root.path());
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .dir("/out/a")
            .file_with_content("/src/a", b"incoming")
            .build(),
    );
    app.shell.with_workspace_mut(|ws, _| {
        ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(vfs.clone(), |_| {})))
    });
    let id = submit(&app, "/src/a");
    let parked = wait(&app, id, |s| s == JobState::AwaitingDecision);
    let Some(quickthorn_api::ParkedDecisions::Collision(choices)) = &parked.decisions else {
        panic!("collision choices");
    };
    let quickthorn_api::DecisionAvailability::Unavailable { reason } = &choices.overwrite else {
        panic!("directory overwrite unavailable");
    };
    explicitly_open(&mut app, id);
    let actions = paint(&mut app);
    assert!(
        !actions.contains("o/s/r/f"),
        "Actions must not offer unavailable Overwrite: {actions}"
    );
    key(&mut app, KeyCode::Enter);
    let text = paint(&mut app);
    assert!(
        !text.contains("o/1 Overwrite"),
        "unavailable control: {text}"
    );
    for line in presentation::wrap(
        &format!("Overwrite unavailable: {}", presentation::escape(reason)),
        72,
    ) {
        assert!(
            text.contains(line.trim_end()),
            "complete wrapped reason remains readable: {text}"
        );
    }
    assert_eq!(key(&mut app, KeyCode::Char('o')), FeedOutcome::Ignored);
    assert_eq!(
        app.query_job(id).unwrap().unwrap().generation,
        parked.generation
    );
    assert_eq!(read(&vfs, "/src/a"), b"incoming");
}

#[test]
fn parked_failure_6_3_available_actions_and_actual_outcomes() {
    for (choice, expected) in [
        ('s', JobState::CompletedWithErrors),
        ('a', JobState::CompletedWithErrors),
        ('x', JobState::Cancelled),
    ] {
        let (mut app, vfs, _root) = fixture();
        let id = submit(&app, "/src/missing");
        let parked = wait(&app, id, |s| s == JobState::AwaitingDecision);
        let failure = parked.parked_failure.as_ref().expect("actual failure");
        let text = paint(&mut app);
        assert!(
            text.contains("decision"),
            "attention remains in the queue: {text}"
        );
        explicitly_open(&mut app, id);
        let text = paint(&mut app);
        assert!(text.contains("Failure"), "{text}");
        assert!(
            text.contains(&presentation::escape(&failure.reason)),
            "{text}"
        );
        assert!(!text.contains("r Retry"), "unsafe Retry must be absent");
        assert!(text.contains("Skip"));
        assert!(text.contains("Abort"));
        key(&mut app, KeyCode::Char(choice));
        let done = wait(&app, id, JobState::is_terminal);
        assert_eq!(done.state, expected);
        assert_eq!(done.failure_count, 1);
        assert!(vfs.read(&VPath::parse("/out/missing").unwrap()).is_err());
        assert_eq!(read(&vfs, "/out/a"), b"original occupant");
    }
}

#[test]
fn parked_failure_6_3_retry_uses_real_available_item_and_original_generation() {
    let (mut app, vfs, _root) = fixture();
    struct OneRead {
        inner: Arc<FakeVfs>,
        fail: std::sync::atomic::AtomicBool,
    }
    impl VfsProvider for OneRead {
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
        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            quickthorn_vfs::Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }
        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
            if self.fail.swap(false, std::sync::atomic::Ordering::AcqRel) {
                return Err(quickthorn_vfs::VfsError::Other {
                    message: "transient source read".into(),
                });
            }
            self.inner.read(path)
        }
        fn write(
            &self,
            path: &VPath,
            opts: quickthorn_vfs::WriteOptions,
        ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
            self.inner.write(path, opts)
        }
    }
    app.shell.with_workspace_mut(|ws, _| {
        ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(
            Arc::new(OneRead {
                inner: vfs.clone(),
                fail: std::sync::atomic::AtomicBool::new(true),
            }),
            |_| {},
        )))
    });
    // Use a noncolliding target so the read fault produces a real item failure.
    let id = match app
        .shell
        .dispatch_command(Command::SubmitJob {
            submission: quickthorn_api::JobSubmission::CopyTo {
                options: Default::default(),
                source: "/src/a".into(),
                target: "/out/retried".into(),
            },
            conflict: quickthorn_api::ConflictPolicy::Ask,
            error: quickthorn_api::ErrorPolicy::Ask,
        })
        .unwrap()
    {
        Some(QueryResult::JobQueued(id)) => id,
        other => panic!("{other:?}"),
    };
    let first = wait(&app, id, |s| s == JobState::AwaitingDecision);
    assert!(
        matches!(first.decisions, Some(quickthorn_api::ParkedDecisions::Failure(ref choices)) if choices.retry == quickthorn_api::DecisionAvailability::Available)
    );
    paint(&mut app);
    explicitly_open(&mut app, id);
    assert!(paint(&mut app).contains("r Retry"));
    key(&mut app, KeyCode::Char('r'));
    let done = wait(&app, id, JobState::is_terminal);
    assert_eq!(done.state, JobState::Completed);
    assert_eq!(done.failure_count, 0);
    assert_eq!(done.progress.bytes_done, b"incoming payload".len() as u64);
    assert_eq!(read(&vfs, "/out/retried"), b"incoming payload");
    assert_eq!(read(&vfs, "/out/a"), b"original occupant");
}

#[test]
fn parked_usability_6_4_automatic_questions_leave_panes_and_other_jobs_usable() {
    for failure in [false, true] {
        let (mut app, vfs, _root) = fixture();
        let id = submit(&app, if failure { "/src/missing" } else { "/src/a" });
        let parked = wait(&app, id, |s| s == JobState::AwaitingDecision);
        assert!(paint(&mut app).contains("decision"));
        assert_eq!(
            app.mode(),
            &UiMode::Normal,
            "automatic parked presentation must not take input"
        );
        let before = app.workspace_snapshot().unwrap().active_side;
        key(&mut app, KeyCode::Tab);
        assert_ne!(app.workspace_snapshot().unwrap().active_side, before);
        // A real second transfer progresses while the first remains parked.
        let other = match app
            .shell
            .dispatch_command(Command::SubmitJob {
                submission: quickthorn_api::JobSubmission::CopyTo {
                    options: Default::default(),
                    source: "/src/a".into(),
                    target: "/out/other".into(),
                },
                conflict: quickthorn_api::ConflictPolicy::Ask,
                error: quickthorn_api::ErrorPolicy::Ask,
            })
            .unwrap()
        {
            Some(QueryResult::JobQueued(id)) => id,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            wait(&app, other, JobState::is_terminal).state,
            JobState::Completed
        );
        assert_eq!(read(&vfs, "/out/other"), b"incoming payload");
        assert_eq!(
            app.query_job(id).unwrap().unwrap().generation,
            parked.generation
        );
        explicitly_open(&mut app, id);
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Esc);
        paint(&mut app);
        assert_eq!(app.mode(), &UiMode::Normal);
        assert_eq!(
            app.query_job(id).unwrap().unwrap().state,
            JobState::AwaitingDecision
        );
        explicitly_open(&mut app, id);
        key(&mut app, KeyCode::Char('s'));
        assert!(wait(&app, id, JobState::is_terminal).state.is_terminal());
        assert_eq!(read(&vfs, "/out/a"), b"original occupant");
    }
}

#[test]
fn parked_usability_6_4_stale_named_input_keeps_its_question_and_never_retries() {
    let (mut app, vfs, _root) = fixture();
    let id = submit(&app, "/src/a");
    let first = wait(&app, id, |s| s == JobState::AwaitingDecision);
    explicitly_open(&mut app, id);
    key(&mut app, KeyCode::Char('n'));
    for ch in "old draft".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    app.shell
        .dispatch_command(Command::ResolveConflictNamed(
            quickthorn_api::NamedConflictResolution {
                job: id,
                name: "occupied".into(),
                expected_generation: Some(first.generation),
            },
        ))
        .unwrap();
    let second = wait_after(&app, id, first.generation);
    paint(&mut app);
    assert_eq!(
        app.conflict_dialog.as_ref().unwrap().name.as_deref(),
        Some("old draft")
    );
    assert!(matches!(
        key(&mut app, KeyCode::Enter),
        FeedOutcome::Failed { .. }
    ));
    assert_eq!(
        app.query_job(id).unwrap().unwrap().generation,
        second.generation
    );
    assert!(vfs.read(&VPath::parse("/out/old draft").unwrap()).is_err());
    assert_eq!(read(&vfs, "/out/a"), b"original occupant");
    assert_eq!(read(&vfs, "/out/occupied"), b"second occupant");
    key(&mut app, KeyCode::Esc);
    explicitly_open(&mut app, id);
    key(&mut app, KeyCode::Char('n'));
    assert_eq!(
        app.conflict_dialog.as_ref().unwrap().name.as_deref(),
        Some("")
    );
    for ch in "fresh".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::Enter);
    wait(&app, id, JobState::is_terminal);
    assert_eq!(read(&vfs, "/out/fresh"), b"incoming payload");
}

#[test]
fn parked_usability_6_4_stale_failure_and_narrow_available_controls() {
    let (mut app, vfs, _root) = fixture();
    let id = match app
        .shell
        .dispatch_command(Command::SubmitJob {
            submission: quickthorn_api::JobSubmission::Copy {
                options: Default::default(),
                sources: vec!["/missing-a".into(), "/missing-b".into()],
                destination: "/out".into(),
            },
            conflict: quickthorn_api::ConflictPolicy::Ask,
            error: quickthorn_api::ErrorPolicy::Ask,
        })
        .unwrap()
    {
        Some(QueryResult::JobQueued(id)) => id,
        other => panic!("{other:?}"),
    };
    let first = wait(&app, id, |s| s == JobState::AwaitingDecision);
    explicitly_open(&mut app, id);
    for (width, height) in [(100, 32), (40, 16), (24, 10)] {
        let text = paint_size(&mut app, width, height);
        assert!(
            text.contains("x Abort"),
            "available Abort is inspectable at {width}x{height}: {text}"
        );
        assert!(text.contains("s Skip"));
        assert!(!text.contains("r Retry"));
    }
    app.shell
        .dispatch_command(Command::ResolveFailure {
            job: id,
            decision: quickthorn_api::FailureDecision::Skip,
            expected_generation: Some(first.generation),
        })
        .unwrap();
    let second = wait_after(&app, id, first.generation);
    paint(&mut app);
    assert!(matches!(
        key(&mut app, KeyCode::Char('x')),
        FeedOutcome::Failed { .. }
    ));
    assert_eq!(
        app.query_job(id).unwrap().unwrap().generation,
        second.generation
    );
    key(&mut app, KeyCode::Char('v'));
    key(&mut app, KeyCode::Char('x'));
    assert_eq!(
        wait(&app, id, JobState::is_terminal).state,
        JobState::Cancelled
    );
    assert_eq!(read(&vfs, "/out/a"), b"original occupant");
}
