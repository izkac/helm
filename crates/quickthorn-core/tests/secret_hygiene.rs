//! Archive passwords stay in memory while the workspace and persistent queue do real work.

#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, ArchivePasswordDecision, ArchivePasswordMethod, ArchivePasswordPurpose,
    Command, Event, JobId, JobState, PaneSide, ParkedDecisions, Query, QueryResult, QueueView,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, to_api_event, EventSubscription,
    Registry, SessionStore, SettingsStore, Workspace,
};
use quickthorn_ops::{Engine, Journal};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use serde::Serialize;
use serde_json::{json, Value};
use tracing_subscriber::fmt::format::FmtSpan;
use zip::{write::SimpleFileOptions, AesMode, ZipArchive, ZipWriter};

const PASSWORD: &str = "SYNTHETIC_archive_hygiene_71f540c5";
const INPUT: &str = "/input/locked.zip";
const MEMBER: &str = "payload.txt";
const UNPACKED: &str = "/out/payload.txt";
const PACKED: &str = "/out/repacked.zip";
const PAYLOAD: &[u8] = b"Original archive hygiene payload\0\xff\n";

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

fn fixture() -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        MEMBER,
        SimpleFileOptions::default().with_aes_encryption(AesMode::Aes256, PASSWORD),
    )
    .unwrap();
    zip.write_all(PAYLOAD).unwrap();
    zip.finish().unwrap().into_inner()
}

fn workspace(storage: &Path, vfs: Arc<FakeVfs>) -> (Workspace, Arc<Engine>) {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut ws = Workspace::new_with_settings(
        mounts,
        path("/input"),
        path("/out"),
        Some(SettingsStore::at(storage.join("settings.toml"))),
    )
    .unwrap();
    ws.set_session_store(SessionStore::at(storage.join("session.toml")));
    let sink = ws.job_event_sink();
    let engine = Arc::new(
        Engine::open(
            ws.vfs_provider(),
            Journal::open(storage.join("queue/queue.jsonl")).unwrap(),
            move |event| {
                tracing::trace!(?event, "queue worker event");
                sink(event);
            },
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    (ws, engine)
}

fn assert_clean(surface: &str, bytes: &[u8]) {
    assert!(!bytes.is_empty(), "{surface} capture was empty");
    assert!(
        !bytes
            .windows(PASSWORD.len())
            .any(|part| part == PASSWORD.as_bytes()),
        "{surface} contained the synthetic archive password"
    );
}

fn assert_clean_json(surface: &str, value: &impl Serialize) {
    assert_clean(surface, &serde_json::to_vec(value).unwrap());
}

struct Frontend {
    ws: Workspace,
    registry: Registry<Workspace>,
}

impl Frontend {
    fn new(ws: Workspace) -> Self {
        Self {
            ws,
            registry: build_registry().unwrap(),
        }
    }

    fn send(&mut self, operation: &str, command: Command) -> Result<Option<QueryResult>, ApiError> {
        let response = handle_command(&mut self.ws, &self.registry, command);
        tracing::trace!(operation, ?response, "core command response");
        assert_clean_json(operation, &response);
        response
    }

    fn query(&mut self, query: Query) -> QueryResult {
        let response = handle_query(
            Some(&mut self.ws),
            &self.registry,
            &default_keymap().unwrap(),
            query,
        );
        tracing::trace!(?response, "core query response");
        assert_clean_json("query response", &response);
        response.unwrap()
    }

    fn submit(&mut self, operation: &str, submission: Value) -> JobId {
        let command = serde_json::from_value(json!({
            "SubmitJob": { "submission": submission, "conflict": "Fail", "error": "Stop" }
        }))
        .unwrap();
        let Some(QueryResult::JobQueued(job)) = self.send(operation, command).unwrap() else {
            panic!("expected {operation} to queue a job");
        };
        job
    }

    fn unlock(&mut self, password: &str) -> Result<Option<QueryResult>, ApiError> {
        self.send(
            "archive.unlock",
            Command::Execute {
                id: "archive.unlock".into(),
                args: json!({"archive": INPUT, "password": password}),
                binding_chord: None,
            },
        )
    }
}

fn read_all(vfs: &FakeVfs, file: &str) -> Vec<u8> {
    vfs.read(&path(file)).unwrap().read_to_end().unwrap()
}

fn assert_packed_payload(vfs: &FakeVfs) {
    let mut zip = ZipArchive::new(Cursor::new(read_all(vfs, PACKED))).unwrap();
    assert_eq!(zip.len(), 1);
    assert_eq!(
        zip.get_aes_verification_key_and_salt(0)
            .unwrap()
            .unwrap()
            .aes_mode,
        AesMode::Aes256
    );
    assert!(matches!(
        zip.by_name(MEMBER),
        Err(zip::result::ZipError::UnsupportedArchive(
            zip::result::ZipError::PASSWORD_REQUIRED
        ))
    ));
    let mut bytes = Vec::new();
    zip.by_name_decrypt(MEMBER, PASSWORD.as_bytes())
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, PAYLOAD);
}

fn exercise_jobs(frontend: &mut Frontend, engine: &Engine) -> (JobId, JobId) {
    let unpack = frontend.submit(
        "file.unpack",
        json!({"Unpack": {"sources": [INPUT], "destination": "/out"}}),
    );
    assert_eq!(engine.wait(unpack), Some(JobState::AwaitingDecision));
    let QueryResult::Job(Some(parked)) = frontend.query(Query::Job { job: unpack }) else {
        panic!("missing parked unpack response");
    };
    assert!(matches!(
        parked.decisions,
        Some(ParkedDecisions::ArchivePassword(ref question))
            if question.archive.as_str() == INPUT
                && question.attempt == 1
                && question.method == ArchivePasswordMethod::ZipAes
                && question.purpose == ArchivePasswordPurpose::Read
    ));

    let rejected = frontend.unlock(&format!("{PASSWORD}-wrong")).unwrap_err();
    assert!(matches!(
        rejected.kind,
        ApiErrorKind::ArchivePasswordRejected { .. }
    ));
    assert_clean("unlock error text", rejected.reason.as_bytes());
    assert!(frontend.unlock(PASSWORD).unwrap().is_none());
    frontend
        .send(
            "resolve archive password",
            Command::ResolveArchivePassword {
                job: unpack,
                decision: ArchivePasswordDecision::Retry,
                expected_generation: Some(parked.generation),
                password: None,
            },
        )
        .unwrap();
    assert_eq!(engine.wait(unpack), Some(JobState::Completed));

    let pack = frontend.submit(
        "file.pack",
        json!({"Pack": {
            "sources": [UNPACKED],
            "destination": PACKED,
            "encryption": {"method": "aes256", "encrypt_names": false},
            "password": PASSWORD
        }}),
    );
    assert_eq!(engine.wait(pack), Some(JobState::Completed));
    (unpack, pack)
}

fn assert_events(events: EventSubscription, jobs: [(JobId, u64); 2]) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = [false; 2];
    let mut check = |event| {
        if let Some(event) = to_api_event(event) {
            assert_clean_json("emitted API event", &event);
            if let Event::JobUpdated { job, generation } = event {
                assert!(generation > 0);
                if let Some(index) = jobs
                    .iter()
                    .position(|&(id, terminal)| id == job && generation >= terminal)
                {
                    seen[index] = true;
                }
            }
        }
        seen
    };
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("workspace emitted completion updates for unpack and pack");
        if check(event) == [true; 2] {
            break;
        }
    }
    events.drain().into_iter().for_each(|event| {
        check(event);
    });
}

fn assert_saved_files(storage: &Path) {
    let session = fs::read_to_string(storage.join("session.toml")).unwrap();
    assert!(
        session.contains(INPUT),
        "session should record the open archive tab"
    );
    assert_clean("session file", session.as_bytes());

    let settings = fs::read_to_string(storage.join("settings.toml")).unwrap();
    assert!(settings.contains("remember_passwords = \"until_exit\""));
    assert_clean("settings file", settings.as_bytes());

    let journal = fs::read_to_string(storage.join("queue/queue.jsonl")).unwrap();
    for marker in ["\"Unpack\"", "\"Pack\"", "\"ArchivePassword\"", "\"Retry\""] {
        assert!(
            journal.contains(marker),
            "missing {marker} in the queue journal"
        );
    }
    assert_clean("queue journal", journal.as_bytes());
}

#[test]
fn secret_hygiene() {
    let storage = tempfile::tempdir().unwrap();
    let root = storage.path();
    let log_path = root.join("trace.log");
    let log = File::create(&log_path).unwrap();
    // Global within this dedicated test binary so queue worker traces are included.
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_span_events(FmtSpan::NEW | FmtSpan::CLOSE)
        .with_writer(move || log.try_clone().unwrap())
        .init();

    fs::create_dir(root.join("queue")).unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/input")
            .dir("/out")
            .file_with_content(INPUT, fixture())
            .build(),
    );
    let (ws, engine) = workspace(root, vfs.clone());
    let events = ws.subscribe();
    let mut frontend = Frontend::new(ws);
    let (unpack, pack) = exercise_jobs(&mut frontend, &engine);
    assert_eq!(read_all(&vfs, UNPACKED), PAYLOAD);
    assert_packed_payload(&vfs);

    frontend
        .ws
        .open_archive(PaneSide::Left, path(INPUT))
        .unwrap();
    // The completed job may release a while-open password before this tab is mounted.
    frontend.unlock(PASSWORD).unwrap();
    let member = path(&format!("{INPUT}/{MEMBER}"));
    let provider = frontend.ws.vfs_provider();
    assert_eq!(
        provider.read(&member).unwrap().read_to_end().unwrap(),
        PAYLOAD
    );
    frontend
        .send("session flush", Command::SessionFlush)
        .unwrap();
    frontend
        .send(
            "update settings",
            serde_json::from_value(json!({"UpdateSettings": {"remember_passwords": "until_exit"}}))
                .unwrap(),
        )
        .unwrap();
    let completed = [unpack, pack].map(|id| (id, engine.job(id).unwrap().generation));
    assert_events(events, completed);
    drop(frontend);
    drop(engine);
    assert_saved_files(root);

    let (reopened, _) = workspace(root, vfs);
    let history = Frontend::new(reopened).query(Query::QueueWindow {
        view: QueueView::History,
        offset: 0,
        len: 10,
        filter: None,
    });
    let QueryResult::QueueWindow(history) = history else {
        panic!("expected replayed queue history");
    };
    assert_eq!(history.total, 2);
    for (id, verb) in [(unpack, "unpack"), (pack, "pack")] {
        assert!(history
            .jobs
            .iter()
            .any(|job| { job.id == id && job.verb == verb && job.state == JobState::Completed }));
    }

    let trace = fs::read_to_string(log_path).unwrap();
    for operation in [
        "archive.unlock",
        "file.unpack",
        "file.pack",
        "session flush",
        "update settings",
    ] {
        assert!(trace
            .lines()
            .any(|line| line.contains("TRACE") && line.contains(operation)));
    }
    assert!(trace
        .lines()
        .any(|line| line.contains("TRACE") && line.contains("queue worker event")));
    assert_clean("trace log", trace.as_bytes());
}
