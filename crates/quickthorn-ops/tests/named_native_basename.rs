//! Supplied names must remain basenames in the selected provider's namespace.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal, OpsError};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, LocalProvider, Metadata, MountTable, MountedProvider,
    VPath, VfsError, VfsProvider,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}

fn submit(engine: &Engine, prefix: &str) -> quickthorn_api::JobId {
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp(&format!("{prefix}/source"))],
                destination: vp(&format!("{prefix}/out")),
            },
            ConflictPolicy::Ask,
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    id
}

fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, directory: &Path, result: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                visit(root, &entry.path(), result);
            } else {
                result.insert(
                    entry.path().strip_prefix(root).unwrap().to_path_buf(),
                    std::fs::read(entry.path()).unwrap(),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    visit(root, root, &mut result);
    result
}

#[cfg(windows)]
#[test]
fn supplied_name_rejects_native_drive_prefix_before_retarget_or_journal() {
    let fixture = tempfile::tempdir().unwrap();
    std::fs::create_dir(fixture.path().join("out")).unwrap();
    std::fs::write(fixture.path().join("source"), b"source bytes").unwrap();
    std::fs::write(fixture.path().join("out/source"), b"collision bytes").unwrap();
    let provider = Arc::new(LocalProvider::new(fixture.path().to_path_buf()));
    let engine = Engine::open(
        provider,
        Journal::open(fixture.path().join("queue.jsonl")).unwrap(),
        |_| {},
    )
    .unwrap();
    let id = submit(&engine, "");

    // Critical RED safety boundary: the baseline resolver may accept this name,
    // but it never resumes this control. The worker stops before any item I/O.
    engine.pause(id).unwrap();
    let before = engine.job(id).unwrap();
    let before_files = files(fixture.path());
    let name = "Z:quickthorn-native-leaf";
    assert!(matches!(
        Path::new(name).components().next(),
        Some(std::path::Component::Prefix(_))
    ));
    let mut joined = fixture.path().join("out");
    joined.push(name);
    assert!(!joined.starts_with(fixture.path()));
    let answer = engine.resolve_conflict_named_observed(id, name, Some(before.generation));
    if answer.is_ok() {
        assert_eq!(engine.wait(id), Some(JobState::Paused));
    }
    // Even on RED, check the owned files before reporting the accepted answer.
    assert_eq!(
        std::fs::read(fixture.path().join("source")).unwrap(),
        b"source bytes"
    );
    assert_eq!(
        std::fs::read(fixture.path().join("out/source")).unwrap(),
        b"collision bytes"
    );
    assert!(
        matches!(&answer, Err(OpsError::InvalidRequest { message }) if message.contains("basename")),
        "native drive-prefixed answer must be refused, got {answer:?}"
    );
    let after = engine.job(id).unwrap();
    assert_eq!(after.state, before.state);
    assert_eq!(after.generation, before.generation);
    assert_eq!(after.parked_on, before.parked_on);
    assert_eq!(after.awaiting_resume, before.awaiting_resume);
    assert_eq!(files(fixture.path()), before_files);

    // The same unanswered question still accepts a real basename. Explicitly
    // resume only after replacing the unsafe spelling with this owned target.
    engine
        .resolve_conflict_named_observed(id, "chosen", Some(before.generation))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Paused));
    assert!(!fixture.path().join("out/chosen").exists());
    engine.resume(id).unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(
        std::fs::read(fixture.path().join("out/chosen")).unwrap(),
        b"source bytes"
    );
    assert_eq!(
        std::fs::read(fixture.path().join("out/source")).unwrap(),
        b"collision bytes"
    );
}

struct NativeMapping {
    inner: Arc<FakeVfs>,
    projections: Arc<Mutex<Vec<VPath>>>,
    metadata_calls: Arc<AtomicUsize>,
}

impl VfsProvider for NativeMapping {
    fn list(&self, path: &VPath, options: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, options)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.metadata_calls.fetch_add(1, Ordering::Relaxed);
        self.inner.metadata(path)
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn project_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<PathBuf> {
        self.projections.lock().unwrap().push(path.clone());
        if path.segments().last().unwrap().as_os_str() == "Z:quickthorn-native-leaf" {
            return Err(VfsError::InvalidInput {
                message: "native projection requires exact normal path components".into(),
            });
        }
        Ok(PathBuf::from("native-root").join(path.display().trim_start_matches('/')))
    }
}

fn virtual_fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", b"source bytes".to_vec())
            .dir("/out")
            .file_with_content("/out/source", b"collision bytes".to_vec())
            .build(),
    )
}

#[test]
fn supplied_name_uses_selected_mount_projection_without_metadata_io() {
    let fixture = tempfile::tempdir().unwrap();
    let native = virtual_fixture();
    let virtual_vfs = virtual_fixture();
    let projections = Arc::new(Mutex::new(Vec::new()));
    let metadata_calls = Arc::new(AtomicUsize::new(0));
    let mut table = MountTable::new();
    table.mount(
        vp("/native"),
        Arc::new(NativeMapping {
            inner: native.clone(),
            projections: projections.clone(),
            metadata_calls: metadata_calls.clone(),
        }),
    );
    table.mount(vp("/virtual"), virtual_vfs.clone());
    let engine = Engine::open(
        Arc::new(MountedProvider::new(table)),
        Journal::open(fixture.path().join("queue.jsonl")).unwrap(),
        |_| {},
    )
    .unwrap();
    let id = submit(&engine, "/native");
    engine.pause(id).unwrap();
    let before = engine.job(id).unwrap();
    let before_files = files(fixture.path());
    let before_metadata = metadata_calls.load(Ordering::Relaxed);
    let answer = engine.resolve_conflict_named_observed(
        id,
        "Z:quickthorn-native-leaf",
        Some(before.generation),
    );
    if answer.is_ok() {
        assert_eq!(engine.wait(id), Some(JobState::Paused));
    }
    assert!(
        matches!(&answer, Err(OpsError::InvalidRequest { message }) if message.contains("basename")),
        "selected provider's non-basename must be refused, got {answer:?}"
    );
    let after = engine.job(id).unwrap();
    assert_eq!(after.state, before.state);
    assert_eq!(after.generation, before.generation);
    assert_eq!(after.parked_on, before.parked_on);
    assert_eq!(files(fixture.path()), before_files);
    assert_eq!(metadata_calls.load(Ordering::Relaxed), before_metadata);
    assert_eq!(
        *projections.lock().unwrap(),
        vec![vp("/out/Z:quickthorn-native-leaf")]
    );

    // Identical spelling on the virtual mount has no native mapping and is a
    // legal exact name there. It must reach the real FakeVfs publication path.
    let virtual_id = submit(&engine, "/virtual");
    engine
        .resolve_conflict_named_observed(virtual_id, "Z:quickthorn-native-leaf", None)
        .unwrap();
    assert_eq!(engine.wait(virtual_id), Some(JobState::Completed));
    assert_eq!(
        virtual_vfs
            .read(&vp("/out/Z:quickthorn-native-leaf"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"source bytes"
    );
    assert_eq!(
        virtual_vfs
            .read(&vp("/out/source"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"collision bytes"
    );
    assert_eq!(projections.lock().unwrap().len(), 1);
    assert!(native
        .metadata(&vp("/out/Z:quickthorn-native-leaf"))
        .is_err());
}

#[cfg(unix)]
#[test]
fn supplied_name_preserves_colon_on_native_unix() {
    let fixture = tempfile::tempdir().unwrap();
    std::fs::create_dir(fixture.path().join("out")).unwrap();
    std::fs::write(fixture.path().join("source"), b"source bytes").unwrap();
    std::fs::write(fixture.path().join("out/source"), b"collision bytes").unwrap();
    let engine = Engine::open(
        Arc::new(LocalProvider::new(fixture.path().to_path_buf())),
        Journal::open(fixture.path().join("queue.jsonl")).unwrap(),
        |_| {},
    )
    .unwrap();
    let id = submit(&engine, "");
    engine
        .resolve_conflict_named_observed(id, "Z:quickthorn-native-leaf", None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(
        std::fs::read(fixture.path().join("out/Z:quickthorn-native-leaf")).unwrap(),
        b"source bytes"
    );
    assert_eq!(
        std::fs::read(fixture.path().join("out/source")).unwrap(),
        b"collision bytes"
    );
}
