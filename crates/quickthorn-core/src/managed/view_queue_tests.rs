#![allow(clippy::unwrap_used)] // Windows-only test fixtures and fault injection.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use quickthorn_api::{
    ManagedAppliedFolder, ManagedApplyOutcome, ManagedConfigEdit, ManagedRestoreCommand,
    ManagedRootMode,
};
use quickthorn_ops::{Engine, EngineUndoStatus, JobEvent, Journal, ProviderIdentity};
use quickthorn_vfs::{
    GuardedRelocationOutcome, LocalProvider, MountTable, MountedProvider, UndoBackupTag, VPath,
    VfsProvider,
};

use super::ManagedStore;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    store: ManagedStore,
}

impl Fixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("managed");
        fs::create_dir(&root).unwrap();
        let store = ManagedStore::at(temporary.path().join("config"));
        store
            .edit_config(
                ManagedConfigEdit::AddRoot {
                    id: "fixture".into(),
                    mode: ManagedRootMode::Observe,
                    path: Some(root.display().to_string()),
                },
                false,
            )
            .unwrap();
        Self {
            _temp: temporary,
            root,
            store,
        }
    }

    fn expired(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir(&path).unwrap();
        fs::write(
            path.join(".quickthorn-lease.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "quickthorn.lease/v1", "kind": "tmp", "producer": "managed-review-test",
                "created": "2000-01-01T00:00:00Z", "path": path.canonicalize().unwrap()
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(path.join("data.txt"), name).unwrap();
        path
    }

    fn engine(
        &self,
        name: &str,
        provider: impl VfsProvider + Send + Sync + 'static,
        sink: impl Fn(JobEvent) + Send + Sync + 'static,
    ) -> Arc<Engine> {
        let identity = ProviderIdentity::new(provider.stable_undo_identity().unwrap());
        Arc::new(
            Engine::open_with_provider_identity(
                Arc::new(provider),
                identity,
                Journal::open(self._temp.path().join(name)).unwrap(),
                sink,
            )
            .unwrap(),
        )
    }

    fn apply(&self, engine: Arc<Engine>) -> Vec<ManagedAppliedFolder> {
        let plan = self.store.plan(Some("fixture"), None).unwrap();
        self.store.apply_in_workspace(plan, engine).unwrap().folders
    }
}

#[test]
fn mismatched_queue_route_is_refused_before_creating_quarantine() {
    let fixture = Fixture::new();
    let folder = fixture.expired("candidate");
    let mut mounts = MountTable::platform_local();
    mounts.mount(
        VPath::from_os_path(&folder).unwrap(),
        Arc::new(LocalProvider::new(fixture._temp.path().to_path_buf())),
    );
    let engine = fixture.engine("queue.jsonl", MountedProvider::new(mounts), |_| {});
    assert!(matches!(
        fixture.apply(engine)[0].outcome,
        ManagedApplyOutcome::Skipped { .. }
    ));
    assert_eq!(fs::read(folder.join("data.txt")).unwrap(), b"candidate");
    assert!(!fixture.root.join(".quickthorn-quarantine").exists());
}

#[test]
fn matching_native_path_on_a_different_mount_is_refused_before_creating_quarantine() {
    let fixture = Fixture::new();
    let folder = fixture.expired("candidate");
    let mut mounts = MountTable::platform_local();
    mounts.mount(
        VPath::from_os_path(&folder).unwrap(),
        Arc::new(LocalProvider::new(folder.clone())),
    );
    let engine = fixture.engine("queue.jsonl", MountedProvider::new(mounts), |_| {});

    assert!(matches!(
        fixture.apply(engine)[0].outcome,
        ManagedApplyOutcome::Skipped { .. }
    ));
    assert_eq!(fs::read(folder.join("data.txt")).unwrap(), b"candidate");
    assert!(!fixture.root.join(".quickthorn-quarantine").exists());
}

#[test]
fn queued_restore_rechecks_the_receipt_after_submission() {
    let fixture = Fixture::new();
    let folder = fixture.expired("candidate");
    let provider = MountedProvider::platform_local();
    let rows = fixture.apply(fixture.engine("apply.jsonl", provider, |_| {}));
    let ManagedApplyOutcome::Quarantined {
        receipt,
        destination,
        ..
    } = &rows[0].outcome
    else {
        panic!("fixture quarantine failed: {rows:?}");
    };
    let receipt = PathBuf::from(receipt);
    let remove = receipt.clone();
    let first = AtomicBool::new(true);
    let engine = fixture.engine(
        "restore.jsonl",
        MountedProvider::platform_local(),
        move |_| {
            if first.swap(false, Ordering::SeqCst) {
                fs::remove_file(&remove).unwrap();
            }
        },
    );
    let result = fixture
        .store
        .restore_in_workspace(&ManagedRestoreCommand { receipt }, &engine);
    assert!(result.is_err(), "{result:?}");
    assert!(!folder.exists());
    assert_eq!(
        fs::read(Path::new(destination).join("data.txt")).unwrap(),
        b"candidate"
    );
}

struct ReceiptCollision {
    local: MountedProvider,
    planted: AtomicBool,
}

impl VfsProvider for ReceiptCollision {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.local.capabilities()
    }

    fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<PathBuf> {
        self.local.to_os_path(path)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.local.metadata(path)
    }

    fn metadata_no_follow(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.local.metadata_no_follow(path)
    }

    fn stable_undo_identity(&self) -> Option<String> {
        self.local.stable_undo_identity()
    }

    fn capture_directory_relocation_identity(
        &self,
        path: &VPath,
    ) -> quickthorn_vfs::Result<String> {
        self.local.capture_directory_relocation_identity(path)
    }

    fn inspect_relocation_identity(
        &self,
        path: &VPath,
        recorded: &str,
    ) -> quickthorn_vfs::Result<String> {
        self.local.inspect_relocation_identity(path, recorded)
    }

    fn relocate_if_identity_matches(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        tag: &UndoBackupTag,
    ) -> quickthorn_vfs::Result<GuardedRelocationOutcome> {
        self.local
            .relocate_if_identity_matches(from, to, identity, tag)
    }

    fn supports_guarded_relocation(&self, from: &VPath, to: &VPath) -> bool {
        if from.display().ends_with("/b-stop") && !self.planted.swap(true, Ordering::SeqCst) {
            let mut receipt = self.local.to_os_path(to).unwrap().into_os_string();
            receipt.push(".receipt.json");
            fs::create_dir(receipt).unwrap();
        }
        self.local.supports_guarded_relocation(from, to)
    }
}

#[test]
fn later_publication_failure_preserves_completed_sibling_undo() {
    let fixture = Fixture::new();
    let first = fixture.expired("a-move");
    let second = fixture.expired("b-stop");
    let third = fixture.expired("c-stays");
    let provider = ReceiptCollision {
        local: MountedProvider::platform_local(),
        planted: AtomicBool::new(false),
    };
    let engine = fixture.engine("queue.jsonl", provider, |_| {});
    let results = fixture.apply(Arc::clone(&engine));
    assert!(matches!(
        results[0].outcome,
        ManagedApplyOutcome::Quarantined { .. }
    ));
    let ManagedApplyOutcome::Failed { failure } = &results[1].outcome else {
        panic!("expected receipt publication failure: {results:?}");
    };
    assert!(Path::new(failure.pending_receipt.as_deref().unwrap()).is_file());
    assert!(!first.exists());
    assert!(!second.exists());
    assert!(third.is_dir());
    let status = engine.undo_status();
    assert!(matches!(status, EngineUndoStatus::Ready(_)), "{status:?}");
    let job = engine.submit_undo().unwrap();
    assert!(engine
        .wait(job)
        .is_some_and(quickthorn_api::JobState::is_clean_success));
    assert_eq!(fs::read(first.join("data.txt")).unwrap(), b"a-move");
    assert!(!second.exists());
    assert!(Path::new(failure.pending_receipt.as_deref().unwrap()).is_file());
}

#[test]
fn blocked_preview_releases_the_workspace_and_pages_one_scan() {
    let fixture = Fixture::new();
    let preview_root = fixture._temp.path().join("preview");
    fs::create_dir_all(preview_root.join("first")).unwrap();
    fs::create_dir(preview_root.join("second")).unwrap();
    let draft = quickthorn_api::ManagedLocationDraft {
        id: "preview".into(),
        mode: ManagedRootMode::Observe,
        path: preview_root.display().to_string(),
        kind: None,
        kinds: None,
        layout: None,
        retain_days: None,
        auto_quarantine: None,
        auto_purge: None,
        auto_configure_tools: false,
    };
    let lock = fixture.store.lock_writer().unwrap();
    let root = VPath::from_os_path(&fixture.root).unwrap();
    let mut workspace =
        crate::Workspace::new(MountTable::platform_local(), root.clone(), root).unwrap();
    workspace.set_managed_store(fixture.store.clone());
    let (send, receive) = mpsc::sync_channel(1);
    let started = draft.clone();
    let worker = std::thread::spawn(move || {
        let preview = workspace
            .preview_managed_location(started, 0, 1, false)
            .unwrap();
        send.send((preview.pending, workspace.active_side()))
            .unwrap();
        workspace
    });
    let reply = receive.recv_timeout(Duration::from_secs(30));
    drop(lock);
    let mut workspace = worker.join().unwrap();
    let (pending, _) = reply.expect("workspace answered while the store's writer lock was held");
    assert!(pending);
    let deadline = Instant::now() + Duration::from_secs(30);
    let first = loop {
        let preview = workspace
            .preview_managed_location(draft.clone(), 0, 1, false)
            .unwrap();
        if !preview.pending {
            break preview;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    };
    fs::create_dir(preview_root.join("third")).unwrap();
    let second = workspace
        .preview_managed_location(draft, 1, 1, false)
        .unwrap();
    assert_eq!(second.total, first.total);
    assert!(second.rows[0].folder.path.ends_with("second"));
}

fn inspect_quarantine(fixture: &Fixture, engine: Arc<Engine>) {
    let root = VPath::from_os_path(&fixture.root).unwrap();
    let mut workspace =
        crate::Workspace::new(MountTable::platform_local(), root.clone(), root).unwrap();
    workspace.set_managed_store(fixture.store.clone());
    workspace.attach_engine(engine);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let response = workspace.managed_quarantine_window(0, 1, false).unwrap();
        if !response.pending {
            return;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn create_job(engine: &Engine, root: &Path, name: &str) {
    let path = VPath::from_os_path(&root.join(name)).unwrap();
    let spec = quickthorn_ops::JobSpec::new(
        quickthorn_ops::JobRequest::Mkdir { path },
        quickthorn_api::ConflictPolicy::Fail,
    );
    let id = engine.submit(spec).unwrap();
    assert_eq!(engine.wait(id), Some(quickthorn_api::JobState::Completed));
}

fn restore_binding(fixture: &Fixture, receipt: &Path) -> PathBuf {
    let digest = blake3::hash(&fs::read(receipt).unwrap());
    fixture
        ._temp
        .path()
        .join("config")
        .join("managed-restore-owners")
        .join(format!("{}.json", digest.to_hex()))
}

#[test]
fn draft_preview_observes_completed_workspace_undo() {
    let fixture = Fixture::new();
    let preview_root = fixture._temp.path().join("preview");
    fs::create_dir(&preview_root).unwrap();
    let engine = fixture.engine("preview.jsonl", MountedProvider::platform_local(), |_| {});
    create_job(&engine, &preview_root, "recent-job");
    let draft = quickthorn_api::ManagedLocationDraft {
        id: "preview".into(),
        mode: ManagedRootMode::Observe,
        path: preview_root.display().to_string(),
        kind: None,
        kinds: None,
        layout: None,
        retain_days: None,
        auto_quarantine: None,
        auto_purge: None,
        auto_configure_tools: false,
    };
    let root = VPath::from_os_path(&fixture.root).unwrap();
    let mut workspace =
        crate::Workspace::new(MountTable::platform_local(), root.clone(), root).unwrap();
    workspace.set_managed_store(fixture.store.clone());
    workspace.attach_engine(Arc::clone(&engine));
    let read = |ws: &mut crate::Workspace| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let result = ws
                .preview_managed_location(draft.clone(), 0, 1, false)
                .unwrap();
            if !result.pending {
                return result;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let before = read(&mut workspace);
    assert_eq!(before.total, 1);
    assert!(before.rows[0].folder.path.ends_with("recent-job"));
    let job = engine.submit_undo().unwrap();
    assert_eq!(engine.wait(job), Some(quickthorn_api::JobState::Completed));
    assert!(!preview_root.join("recent-job").exists());
    assert_eq!(read(&mut workspace).total, 0);
}

#[test]
fn repeated_apply_and_undo_retire_their_own_receipts() {
    let fixture = Fixture::new();
    let folder = fixture.expired("candidate");
    let engine = fixture.engine("apply.jsonl", MountedProvider::platform_local(), |_| {});
    for iteration in 0..3 {
        let applied = fixture.apply(Arc::clone(&engine));
        let ManagedApplyOutcome::Quarantined {
            receipt,
            destination,
            ..
        } = &applied[0].outcome
        else {
            panic!("expected quarantine receipt: {applied:?}");
        };
        assert!(Path::new(receipt).is_file());
        let undo = engine.submit_undo().unwrap();
        assert_eq!(engine.wait(undo), Some(quickthorn_api::JobState::Completed));
        assert_eq!(fs::read(folder.join("data.txt")).unwrap(), b"candidate");
        assert!(!Path::new(destination).exists());
        if iteration == 2 {
            // Stop after removing the receipt but before acknowledging its proof.
            fs::remove_file(receipt).unwrap();
        }
        assert_eq!(engine.managed_receipt_obligations().len(), 1);
        inspect_quarantine(&fixture, Arc::clone(&engine));
        assert!(
            !Path::new(receipt).exists(),
            "Undo left the receipt at {receipt}"
        );
        assert!(engine.managed_receipt_obligations().is_empty());
    }
}

#[test]
fn another_configuration_cannot_consume_the_active_restore_receipt() {
    let fixture = Fixture::new();
    let other = ManagedStore::at(fixture._temp.path().join("other-config"));
    other
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "fixture".into(),
                mode: ManagedRootMode::Observe,
                path: Some(fixture.root.display().to_string()),
            },
            false,
        )
        .unwrap();
    let folder = fixture.expired("candidate");
    let engine = fixture.engine(
        "shared-root.jsonl",
        MountedProvider::platform_local(),
        |_| {},
    );
    let applied = fixture.apply(Arc::clone(&engine));
    let ManagedApplyOutcome::Quarantined {
        receipt,
        destination,
        ..
    } = &applied[0].outcome
    else {
        panic!("expected quarantine receipt: {applied:?}");
    };
    let command = ManagedRestoreCommand {
        receipt: receipt.into(),
    };
    let trusted = fs::read(&command.receipt).unwrap();
    fixture
        .store
        .restore_in_workspace(&command, &engine)
        .unwrap();
    let repeated = other.restore(&command).unwrap();
    assert_eq!(
        repeated.receipt_remaining.as_deref(),
        Some(command.receipt.as_path())
    );
    assert_eq!(fs::read(&command.receipt).unwrap(), trusted);
    let undo = engine.submit_undo().unwrap();
    assert_eq!(engine.wait(undo), Some(quickthorn_api::JobState::Completed));
    assert!(!folder.exists());
    assert_eq!(
        fs::read(Path::new(destination).join("data.txt")).unwrap(),
        b"candidate"
    );
    assert_eq!(fs::read(&command.receipt).unwrap(), trusted);

    // A later restore of this exact receipt happens in the same journal.
    // Acknowledging it must also settle the earlier restore generation.
    fixture
        .store
        .restore_in_workspace(&command, &engine)
        .unwrap();
    create_job(&engine, fixture._temp.path(), "new-work");
    inspect_quarantine(&fixture, Arc::clone(&engine));
    assert!(!command.receipt.exists());
    drop(engine);
    let queue = fixture._temp.path().join("shared-root.jsonl");
    let mut journal = Journal::open(&queue).unwrap();
    assert!(journal.compact().unwrap());
    drop(journal);
    let reopened = fixture.engine(
        "shared-root.jsonl",
        MountedProvider::platform_local(),
        |_| {},
    );
    assert!(reopened.managed_receipt_obligations().is_empty());
}

#[test]
fn completed_apply_replays_receipt_provenance_after_losing_the_derived_proof() {
    for interrupted_cleanup in [false, true] {
        let fixture = Fixture::new();
        let folder = fixture.expired("candidate");
        let queue_name = "crashed-apply.jsonl";
        let engine = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
        let applied = fixture.apply(Arc::clone(&engine));
        let ManagedApplyOutcome::Quarantined {
            receipt,
            destination,
            ..
        } = &applied[0].outcome
        else {
            panic!("expected quarantine receipt: {applied:?}");
        };
        assert!(Path::new(receipt).is_file());
        drop(engine);

        // Keep the real durable prefix through Finished and discard the derived
        // companion, as if Quickthorn stopped just before publishing it.
        let queue = fixture._temp.path().join(queue_name);
        let mut prefix = String::new();
        for line in fs::read_to_string(&queue).unwrap().lines() {
            prefix.push_str(line);
            prefix.push('\n');
            if line.starts_with("{\"Finished\":") {
                break;
            }
        }
        assert!(prefix.lines().last().unwrap().starts_with("{\"Finished\":"));
        fs::write(&queue, prefix).unwrap();
        let proofs = fixture
            ._temp
            .path()
            .join(".quickthorn-managed-receipt-proofs");
        let incarnation = fs::read_dir(proofs)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let proof = fs::read_dir(&incarnation)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::remove_file(&proof).unwrap();

        let engine = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
        let undo = engine.submit_undo().unwrap();
        assert_eq!(engine.wait(undo), Some(quickthorn_api::JobState::Completed));
        assert_eq!(fs::read(folder.join("data.txt")).unwrap(), b"candidate");
        assert!(!Path::new(destination).exists());
        assert_eq!(engine.managed_receipt_obligations().len(), 1);

        // Even after compaction, the unacknowledged forward and inverse
        // checkpoints can rebuild the returned proof.
        create_job(&engine, fixture._temp.path(), "new-work");
        drop(engine);
        let mut journal = Journal::open(&queue).unwrap();
        assert!(journal.compact().unwrap());
        drop(journal);
        fs::remove_file(&proof).unwrap();
        let engine = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
        assert_eq!(engine.managed_receipt_obligations().len(), 1);
        if interrupted_cleanup {
            fs::remove_file(receipt).unwrap();
            drop(engine);
            let engine = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
            inspect_quarantine(&fixture, Arc::clone(&engine));
            assert!(engine.managed_receipt_obligations().is_empty());
        } else {
            inspect_quarantine(&fixture, Arc::clone(&engine));
            assert!(engine.managed_receipt_obligations().is_empty());
            drop(engine);
        }
        assert!(!Path::new(receipt).exists());

        let reopened = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
        assert!(reopened.managed_receipt_obligations().is_empty());
        drop(reopened);
        let mut journal = Journal::open(&queue).unwrap();
        assert!(journal.compact().unwrap());
        drop(journal);
        let reopened = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
        assert!(reopened.managed_receipt_obligations().is_empty());
        assert_eq!(fs::read_dir(incarnation).unwrap().count(), 0);
    }
}

#[test]
fn retrying_apply_first_preserves_the_pending_restore_owner_cleanup() {
    let fixture = Fixture::new();
    let original = fixture.expired("candidate");
    let queue_name = "cleanup-queue.jsonl";
    let queue = fixture._temp.path().join(queue_name);
    let engine = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
    let applied = fixture.apply(Arc::clone(&engine));
    let ManagedApplyOutcome::Quarantined { receipt, .. } = &applied[0].outcome else {
        panic!("expected a quarantine receipt: {applied:?}");
    };
    let receipt = Path::new(receipt);
    fixture
        .store
        .restore_in_workspace(
            &ManagedRestoreCommand {
                receipt: receipt.to_path_buf(),
            },
            &engine,
        )
        .unwrap();
    create_job(&engine, fixture._temp.path(), "new-work");
    let owner = restore_binding(&fixture, receipt);
    assert!(owner.exists());
    assert_eq!(engine.managed_receipt_obligations().len(), 2);

    // Simulate interruption after deleting the shared receipt but before
    // removing its Restore owner's binding.
    fs::remove_file(receipt).unwrap();
    drop(engine);
    let engine = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
    let apply = engine
        .managed_receipt_obligations()
        .into_iter()
        .find(|obligation| obligation.receipt.restore_generation.is_none())
        .unwrap();
    {
        let _settings = fixture.store.lock_writer().unwrap();
        let (documents, _, _) = super::config::Documents::read(&fixture.store.dir).unwrap();
        let config = documents.validate(&fixture.store.dir).unwrap();
        let config_dir = super::plan_file::canonicalize(&fixture.store.dir).unwrap();
        super::quarantine_actions::retry_companion_cleanup(&config, &config_dir, &engine, apply)
            .unwrap();
    }
    assert!(owner.exists());
    assert!(
        engine
            .managed_receipt_obligations()
            .iter()
            .any(|obligation| obligation.receipt.restore_generation.is_some()),
        "the Apply retry must leave the Restore cleanup reachable"
    );
    fixture
        .store
        .retry_receipt_metadata_cleanup(&engine)
        .unwrap();
    assert!(!owner.exists());
    assert!(engine.managed_receipt_obligations().is_empty());
    drop(engine);

    let mut journal = Journal::open(&queue).unwrap();
    assert!(journal.compact().unwrap());
    drop(journal);
    let engine = fixture.engine(queue_name, MountedProvider::platform_local(), |_| {});
    assert!(!owner.exists());
    assert!(engine.managed_receipt_obligations().is_empty());
    assert_eq!(fs::read(original.join("data.txt")).unwrap(), b"candidate");
}

#[test]
fn a_different_queue_cannot_retire_a_forged_restore_marker() {
    let fixture = Fixture::new();
    let owner = fixture.engine("owner.jsonl", MountedProvider::platform_local(), |_| {});
    let first = fixture.expired("first");
    let applied = fixture.apply(Arc::clone(&owner));
    let ManagedApplyOutcome::Quarantined {
        receipt: owned_receipt,
        ..
    } = &applied[0].outcome
    else {
        panic!("expected first quarantine receipt: {applied:?}");
    };
    fixture
        .store
        .restore_in_workspace(
            &ManagedRestoreCommand {
                receipt: owned_receipt.into(),
            },
            &owner,
        )
        .unwrap();
    fs::write(first.join(".keep"), b"keep during the other queue's apply").unwrap();

    fixture.expired("other");
    let other = fixture.engine("other.jsonl", MountedProvider::platform_local(), |_| {});
    let applied = fixture.apply(Arc::clone(&other));
    let ManagedApplyOutcome::Quarantined {
        receipt: other_receipt,
        ..
    } = &applied[0].outcome
    else {
        panic!("expected other quarantine receipt: {applied:?}");
    };
    fixture
        .store
        .restore_in_workspace(
            &ManagedRestoreCommand {
                receipt: other_receipt.into(),
            },
            &other,
        )
        .unwrap();
    create_job(&other, fixture._temp.path(), "other-work");

    let owned_marker = restore_binding(&fixture, Path::new(owned_receipt));
    let mut forged: serde_json::Value =
        serde_json::from_slice(&fs::read(&owned_marker).unwrap()).unwrap();
    let other_marker: serde_json::Value = serde_json::from_slice(
        &fs::read(restore_binding(&fixture, Path::new(other_receipt))).unwrap(),
    )
    .unwrap();
    forged["incarnation"] = other_marker["incarnation"].clone();
    forged["job"] = other_marker["job"].clone();
    forged["generation"] = other_marker["generation"].clone();
    fs::write(&owned_marker, serde_json::to_vec(&forged).unwrap()).unwrap();
    inspect_quarantine(&fixture, other);

    assert!(Path::new(owned_receipt).is_file());
    let undo = owner.submit_undo().unwrap();
    assert_eq!(owner.wait(undo), Some(quickthorn_api::JobState::Completed));
    assert!(!first.exists());
}

#[test]
fn older_real_restore_in_another_compacted_queue_cannot_retire_current_receipt() {
    let fixture = Fixture::new();
    let folder = fixture.expired("candidate");
    let older = fixture.engine("older.jsonl", MountedProvider::platform_local(), |_| {});
    let applied = fixture.apply(Arc::clone(&older));
    let ManagedApplyOutcome::Quarantined {
        receipt,
        destination,
        ..
    } = &applied[0].outcome
    else {
        panic!("expected quarantine receipt: {applied:?}");
    };
    let command = ManagedRestoreCommand {
        receipt: receipt.into(),
    };
    fixture
        .store
        .restore_in_workspace(&command, &older)
        .unwrap();
    let binding = restore_binding(&fixture, &command.receipt);
    let older_binding = fs::read(&binding).unwrap();
    let undo = older.submit_undo().unwrap();
    assert_eq!(older.wait(undo), Some(quickthorn_api::JobState::Completed));
    assert!(Path::new(destination).is_dir());
    create_job(&older, fixture._temp.path(), "later-old-queue-work");
    drop(older);
    let mut journal = Journal::open(fixture._temp.path().join("older.jsonl")).unwrap();
    assert!(journal.compact().unwrap());
    drop(journal);
    let older = fixture.engine("older.jsonl", MountedProvider::platform_local(), |_| {});

    let current = fixture.engine("current.jsonl", MountedProvider::platform_local(), |_| {});
    fixture
        .store
        .restore_in_workspace(&command, &current)
        .unwrap();
    assert_ne!(fs::read(&binding).unwrap(), older_binding);
    fs::write(format!("{receipt}.restore-undo"), older_binding).unwrap();
    inspect_quarantine(&fixture, older);
    assert!(command.receipt.is_file());
    assert_eq!(fs::read(folder.join("data.txt")).unwrap(), b"candidate");
    let undo = current.submit_undo().unwrap();
    assert_eq!(
        current.wait(undo),
        Some(quickthorn_api::JobState::Completed)
    );
    assert!(!folder.exists());
    assert!(Path::new(destination).is_dir());
}

#[test]
fn receipt_retirement_uses_only_the_original_durable_queue() {
    let fixture = Fixture::new();
    let original = fixture.expired("candidate");
    let provider = MountedProvider::platform_local();
    let engine = fixture.engine("queue.jsonl", provider, |_| {});
    let report = fixture.apply(Arc::clone(&engine));
    let ManagedApplyOutcome::Quarantined { receipt, .. } = &report[0].outcome else {
        panic!("no quarantine receipt: {report:?}");
    };
    let receipt = PathBuf::from(receipt);
    fixture
        .store
        .restore_in_workspace(
            &ManagedRestoreCommand {
                receipt: receipt.clone(),
            },
            &engine,
        )
        .unwrap();
    assert!(receipt.is_file());
    let file = fixture._temp.path().join("queue.jsonl");
    let preserved = fixture._temp.path().join("preserved.jsonl");
    drop(engine);
    fs::rename(&file, &preserved).unwrap();
    let replacement = fixture.engine("queue.jsonl", MountedProvider::platform_local(), |_| {});
    for name in ["replacement-a", "replacement-b", "replacement-c"] {
        create_job(&replacement, fixture._temp.path(), name);
    }
    inspect_quarantine(&fixture, replacement);
    assert!(receipt.is_file());
    fs::remove_file(&file).unwrap();
    fs::rename(&preserved, &file).unwrap();

    let reopened = fixture.engine("queue.jsonl", MountedProvider::platform_local(), |_| {});
    inspect_quarantine(&fixture, Arc::clone(&reopened));
    assert!(
        receipt.is_file(),
        "the active Undo still refers to this receipt"
    );
    let marker_path = restore_binding(&fixture, &receipt);
    let authentic = fs::read(&marker_path).unwrap();
    let mut forged: serde_json::Value = serde_json::from_slice(&authentic).unwrap();
    forged["job"] = serde_json::json!(1);
    fs::write(&marker_path, serde_json::to_vec(&forged).unwrap()).unwrap();
    inspect_quarantine(&fixture, Arc::clone(&reopened));
    assert!(
        receipt.is_file(),
        "an obsolete job number cannot override the active relocation"
    );
    fs::write(&marker_path, authentic).unwrap();
    create_job(&reopened, fixture._temp.path(), "new-work");
    drop(reopened);
    let mut journal = Journal::open(&file).unwrap();
    assert!(journal.compact().unwrap());
    drop(journal);
    let compacted = fixture.engine("queue.jsonl", MountedProvider::platform_local(), |_| {});
    inspect_quarantine(&fixture, compacted);
    assert!(!receipt.exists());
    assert!(!marker_path.exists());
    assert_eq!(fs::read(original.join("data.txt")).unwrap(), b"candidate");
}
