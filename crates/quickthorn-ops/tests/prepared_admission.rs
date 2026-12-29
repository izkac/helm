//! UX D4: encoding is preparation; acceptance is durable before worker scans.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_ops::{
    ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal, Phase, ProviderIdentity,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{Metadata, VPath, VfsError, VfsProvider};
use std::sync::{Arc, Condvar, Mutex};

fn p(text: &str) -> VPath {
    VPath::parse(text).unwrap()
}

#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}
impl Gate {
    fn arrive(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_all();
        while !state.1 {
            state = self.changed.wait(state).unwrap();
        }
    }
    fn wait(&self) {
        let state = self.state.lock().unwrap();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, std::time::Duration::from_secs(10), |state| !state.0)
            .unwrap();
        assert!(state.0, "worker reached planning");
    }
    fn open(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}
struct OpenOnDrop(Arc<Gate>);
impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.open();
    }
}
struct HeldProvider {
    inner: Arc<FakeVfs>,
    gate: Arc<Gate>,
}
impl VfsProvider for HeldProvider {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.inner.capabilities()
    }
    fn metadata(&self, path: &VPath) -> Result<Metadata, VfsError> {
        self.gate.arrive();
        self.inner.metadata(path)
    }
}
fn fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/a", b"intent survives")
            .dir("/out")
            .build(),
    )
}
fn spec() -> JobSpec {
    JobSpec::new(
        JobRequest::TransferChildren {
            operation: quickthorn_api::TransferOperation::Copy,
            parent: p("/src"),
            names: vec![quickthorn_vfs::VfsName::from("a")].into(),
            destination: p("/out"),
        },
        ConflictPolicy::Fail,
    )
}

#[test]
fn ux_d5_preparation_shares_native_names_without_expanding_paths() {
    let engine = Engine::new(fixture(), |_| {});
    let names: Arc<[quickthorn_vfs::VfsName]> = vec![quickthorn_vfs::VfsName::from("a")].into();
    let prepared = engine
        .prepare_deferred_submission(JobSpec::new(
            JobRequest::TransferChildren {
                operation: quickthorn_api::TransferOperation::Copy,
                parent: p("/src"),
                names: names.clone(),
                destination: p("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    let JobRequest::TransferChildren {
        names: retained, ..
    } = prepared.request()
    else {
        panic!("preparation expanded the full path set");
    };
    assert!(Arc::ptr_eq(&names, retained));
    assert!(engine.jobs().is_empty());
}

#[test]
fn ux_d5_virtual_leaf_keeps_backslashes_on_every_host() {
    let name = quickthorn_vfs::VfsName::from("remote\\leaf");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_named("/src", name.clone(), 1)
            .dir("/out")
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let prepared = engine
        .prepare_deferred_submission(JobSpec::new(
            JobRequest::TransferChildren {
                operation: quickthorn_api::TransferOperation::Copy,
                parent: p("/src"),
                names: vec![name.clone()].into(),
                destination: p("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("provider owns its leaf syntax");
    let job = engine.submit_prepared_deferred(prepared).unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let mut target = p("/out");
    target.push(name);
    assert_eq!(vfs.metadata(&target).unwrap().size, 1);
}

#[test]
#[cfg(windows)]
fn ux_d5_native_leaf_cannot_use_a_virtual_backslash_to_escape_its_parent() {
    struct NativeLike(Arc<FakeVfs>);
    impl VfsProvider for NativeLike {
        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            self.0.capabilities()
        }
        fn metadata(&self, path: &VPath) -> Result<Metadata, VfsError> {
            self.0.metadata(path)
        }
        fn project_os_path(&self, _: &VPath) -> Result<std::path::PathBuf, VfsError> {
            Ok(std::path::PathBuf::from(r"C:\owned-provider-root"))
        }
    }
    let engine = Engine::new(Arc::new(NativeLike(fixture())), |_| {});
    for name in [r"..\outside", "C:", "C:outside"] {
        let mut request = spec();
        if let JobRequest::TransferChildren { names, .. } = &mut request.request {
            *names = vec![quickthorn_vfs::VfsName::from(name)].into();
        }
        assert!(
            engine.prepare_deferred_submission(request.clone()).is_err(),
            "native leaf {name:?}"
        );
        assert!(
            engine.submit(request).is_err(),
            "worker planning enforces the same boundary"
        );
    }
    assert!(engine.jobs().is_empty());
}

#[test]
fn ux_d5_compact_sources_cannot_smuggle_path_components() {
    let engine = Engine::new(fixture(), |_| {});
    for name in ["", ".", "..", "../a", "a/b", "nul\0name"] {
        assert!(engine
            .prepare_deferred_submission(JobSpec::new(
                JobRequest::TransferChildren {
                    operation: quickthorn_api::TransferOperation::Copy,
                    parent: p("/src"),
                    names: vec![quickthorn_vfs::VfsName::from(name)].into(),
                    destination: p("/out"),
                },
                ConflictPolicy::Fail
            ))
            .is_err());
    }
    assert!(engine.jobs().is_empty());
}

#[test]
fn ux_d4_prepared_acceptance_recovers_while_planning_is_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("queue.jsonl");
    let gate = Arc::new(Gate::default());
    let _release = OpenOnDrop(gate.clone());
    let engine = Engine::open_with_provider_identity(
        Arc::new(HeldProvider {
            inner: fixture(),
            gate: gate.clone(),
        }),
        ProviderIdentity::new("fake:prepared"),
        Journal::open(&journal).unwrap(),
        |_| {},
    )
    .unwrap();
    let before = std::fs::read(&journal).unwrap();
    let prepared = engine.prepare_deferred_submission(spec()).unwrap();
    assert!(engine.jobs().is_empty());
    assert_eq!(
        std::fs::read(&journal).unwrap(),
        before,
        "preview must not change the durable queue"
    );
    let id = engine.submit_prepared_deferred(prepared).unwrap();
    gate.wait();
    assert_eq!(engine.observation(id).unwrap().phase, Phase::Preparing);
    let accepted = std::fs::read(&journal).unwrap();
    let text = std::str::from_utf8(&accepted).unwrap();
    let transition = text
        .find("{\"Version\":7}")
        .expect("compact intent declares format 7");
    let request = text
        .find("\"TransferChildren\"")
        .expect("one shared parent request");
    assert!(
        transition < request,
        "older readers must refuse before the compact request"
    );
    assert!(
        accepted.len() > before.len(),
        "intent must be durable when acceptance returns"
    );
    let recovery = dir.path().join("recovery.jsonl");
    std::fs::write(&recovery, accepted).unwrap();
    let vfs = fixture();
    let reopened = Engine::open_with_provider_identity(
        vfs.clone(),
        ProviderIdentity::new("fake:prepared"),
        Journal::open(recovery).unwrap(),
        |_| {},
    )
    .unwrap();
    assert_eq!(reopened.job(id).unwrap().state, JobState::Queued);
    assert!(
        vfs.metadata(&p("/out/a")).is_err(),
        "recovery must await explicit resume"
    );
    reopened.resume_recovered_job(id).unwrap();
    assert_eq!(reopened.wait(id), Some(JobState::Completed));
    assert_eq!(
        vfs.read(&p("/out/a")).unwrap().read_to_end().unwrap(),
        b"intent survives"
    );
    engine.cancel(id).unwrap();
    gate.open();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
}

#[test]
fn ux_d4_prepared_request_belongs_to_its_engine() {
    let first = Engine::new(fixture(), |_| {});
    let second = Engine::new(fixture(), |_| {});
    let prepared = first.prepare_deferred_submission(spec()).unwrap();
    assert!(second.submit_prepared_deferred(prepared).is_err());
    assert!(first.jobs().is_empty());
    assert!(second.jobs().is_empty());
}
