//! `file.multi_rename.undo` refusal wording once a newer step tops the
//! multi-step undo history.

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_ops::{EngineUndoStatus, UndoOrigin};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};

use super::Workspace;
use crate::error::CoreError;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("fixture path")
}

#[test]
fn multi_rename_undo_alias_names_the_newer_latest_step_in_plain_words() {
    let vfs = Arc::new(FakeVfs::builder().dir("/left").dir("/right").build());
    let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;
    let mut table = MountTable::new();
    table.mount(VPath::root(), Arc::clone(&provider));
    let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
    let journal_dir = tempfile::tempdir().expect("journal directory");
    let journal =
        quickthorn_ops::Journal::open(journal_dir.path().join("queue.jsonl")).expect("journal");
    let engine = quickthorn_ops::Engine::open_with_provider_identity(
        provider,
        quickthorn_ops::ProviderIdentity::new("fake:multi-rename-undo"),
        journal,
        ws.job_event_sink(),
    )
    .expect("engine");
    let engine = Arc::new(engine);
    ws.attach_engine(Arc::clone(&engine));

    let folder = vp("/left/newer");
    ws.submit_job_returning_id(
        quickthorn_ops::JobRequest::Mkdir {
            path: folder.clone(),
        },
        quickthorn_ops::ConflictPolicy::Fail,
    )
    .expect("newer mkdir");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !matches!(engine.undo_status(), EngineUndoStatus::Ready(ref d) if d.origin() == UndoOrigin::Mkdir)
    {
        assert!(Instant::now() < deadline, "mkdir never became undoable");
        std::thread::sleep(Duration::from_millis(5));
    }

    let error = ws
        .undo_multi_rename()
        .expect_err("a newer step must refuse the multi-rename alias");
    match error {
        CoreError::UndoUnsupported(reason) => assert_eq!(
            reason,
            "a newer operation is now the latest step in undo history"
        ),
        other => panic!("expected UndoUnsupported, got {other:?}"),
    }
    assert!(
        vfs.metadata(&folder).is_ok(),
        "the refusal must not undo the newer step"
    );
}
