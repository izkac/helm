use super::*;
use quickthorn_platform::editor::FakeEditor;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, WriteOptions};
use std::sync::Arc;

mod edit_session_api;
mod review_regressions;

struct Fixture {
    ws: Workspace,
    vfs: Arc<FakeVfs>,
    editor: Arc<FakeEditor>,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new(
        builder: quickthorn_testkit::FakeVfsBuilder,
        mode: RemoteEditSyncMode,
        limit: u64,
    ) -> Self {
        let root = tempfile::tempdir().expect("private fixture directory");
        let vfs = Arc::new(builder.build());
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), vfs.clone());
        let mut ws =
            Workspace::new(mounts, VPath::root(), VPath::root()).expect("fixture workspace");
        ws.set_edit_sessions_dir(root.path().join("sessions"))
            .expect("select fixture storage");
        let store = crate::SettingsStore::at(root.path().join("settings.toml"));
        let mut settings = crate::Settings::default();
        settings.tools.remote_edit_sync_mode = mode;
        settings.tools.remote_edit_max_bytes = limit;
        store.save(&settings).expect("save fixture settings");
        ws.set_settings_store(store);
        let engine =
            quickthorn_ops::Engine::new(Arc::new(ws.mounted_provider()), ws.job_event_sink());
        ws.attach_engine(Arc::new(engine));
        let editor = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(editor.clone());
        Self {
            ws,
            vfs,
            editor,
            root,
        }
    }

    fn prompt() -> Self {
        Self::new(builder(), RemoteEditSyncMode::Prompt, 1024)
    }

    fn open(&mut self) -> EditSessionRecord {
        self.ws
            .edit_file_with_editor(Some(source()), Some("test-editor"))
            .expect("launch fake editor");
        let record = self.record();
        assert_eq!(
            record.temp_file.file_name().expect("preserved basename"),
            "notes.txt"
        );
        record
    }

    fn record(&self) -> EditSessionRecord {
        let records = self.ws.edit_sessions();
        assert_eq!(records.len(), 1);
        records.into_iter().next().expect("one tracked edit")
    }

    fn settle(&mut self, job: quickthorn_api::JobId) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self
            .ws
            .engine()
            .expect("fixture engine")
            .job(job)
            .expect("tracked publish job")
            .state
            .is_terminal()
        {
            assert!(Instant::now() < deadline, "write-back did not settle");
            std::thread::yield_now();
        }
        self.ws.reconcile_completed_operations();
    }

    fn remote(&self) -> Vec<u8> {
        self.vfs
            .read(&source())
            .expect("open fixture source")
            .read_to_end()
            .expect("read fixture source")
    }
}

fn source() -> VPath {
    VPath::parse("/notes.txt").expect("absolute fixture path")
}

fn builder() -> quickthorn_testkit::FakeVfsBuilder {
    FakeVfs::builder().file_with_content("/notes.txt", "original")
}

#[test]
fn prompt_save_publishes_and_updates_the_manifest() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    std::fs::write(&record.temp_file, "local edit").expect("save local edit");
    fx.ws.poll_edit_sessions_now();
    assert_eq!(fx.record().state, EditSessionState::ModifiedPendingSync);
    assert_eq!(fx.remote(), b"original");
    let job = fx
        .ws
        .sync_edit_session(&record.id, false)
        .expect("queue publish");
    fx.settle(job);
    assert_eq!(fx.remote(), b"local edit");
    assert_eq!(fx.record().state, EditSessionState::Clean);
    let path = record
        .temp_file
        .with_file_name(".quickthorn-edit-session.json");
    let manifest: EditSessionManifest =
        serde_json::from_slice(&std::fs::read(path).expect("read updated manifest"))
            .expect("parse updated manifest");
    assert_eq!(
        manifest.base_sha256,
        hash_file_sha256(&record.temp_file).expect("hash editor copy")
    );
}

#[test]
fn auto_mode_detects_atomic_rename_save() {
    let mut fx = Fixture::new(builder(), RemoteEditSyncMode::Auto, 1024);
    let record = fx.open();
    let staged = record.temp_file.with_extension("tmp");
    std::fs::write(&staged, "rename save").expect("stage editor save");
    std::fs::rename(staged, &record.temp_file).expect("replace editor copy");
    fx.ws.poll_edit_sessions_now();
    let job = fx
        .record()
        .active_job_id
        .expect("auto mode queued a publish");
    fx.settle(job);
    assert_eq!(fx.remote(), b"rename save");
    assert_eq!(fx.record().state, EditSessionState::Clean);
}

#[test]
fn a_save_during_upload_stays_pending_after_the_first_publish() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    let (stall, gate) = FaultRule::hang(OpKind::Write);
    fx.vfs.schedule(stall.on_path(&source()));
    std::fs::write(&record.temp_file, "first").expect("save first edit");
    let job = fx
        .ws
        .sync_edit_session(&record.id, false)
        .expect("queue first publish");
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let second_save = std::fs::write(&record.temp_file, "second");
    gate.release();
    assert!(entered, "write-back did not reach the provider");
    second_save.expect("save while first upload is running");

    fx.settle(job);
    assert_eq!(fx.remote(), b"first");
    assert_eq!(fx.record().state, EditSessionState::ModifiedPendingSync);
    let job = fx
        .ws
        .sync_edit_session(&record.id, false)
        .expect("queue second publish");
    fx.settle(job);
    assert_eq!(fx.remote(), b"second");
    assert_eq!(fx.record().state, EditSessionState::Clean);
}

#[test]
fn cancelled_write_back_abandons_staging_and_keeps_the_edit() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    let (stall, gate) = FaultRule::hang(OpKind::Write);
    fx.vfs.schedule(stall.on_path(&source()));
    std::fs::write(&record.temp_file, "local").expect("save local edit");
    let job = fx
        .ws
        .sync_edit_session(&record.id, false)
        .expect("queue publish");
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let cancel = fx.ws.engine().expect("fixture engine").cancel(job);
    gate.release();
    assert!(entered, "write-back did not reach the provider");
    cancel.expect("cancel write-back");

    fx.settle(job);
    assert_eq!(fx.remote(), b"original");
    assert_eq!(fx.record().state, EditSessionState::SyncFailed);
    assert_eq!(
        std::fs::read(&record.temp_file).expect("preserved edit"),
        b"local"
    );
}

#[test]
fn same_size_remote_change_conflicts_in_both_modes_and_force_can_publish() {
    for mode in [RemoteEditSyncMode::Prompt, RemoteEditSyncMode::Auto] {
        let mut fx = Fixture::new(builder(), mode, 1024);
        let record = fx.open();
        let mut writer = fx
            .vfs
            .write(&source(), WriteOptions::default())
            .expect("stage an external change");
        writer
            .write_all(b"external")
            .expect("write external changes");
        writer.finish().expect("publish external changes");
        std::fs::write(&record.temp_file, "local").expect("save local edit");
        fx.ws.poll_edit_sessions_now();
        if mode == RemoteEditSyncMode::Auto {
            assert_eq!(fx.record().state, EditSessionState::Conflict);
        }
        assert!(matches!(
            fx.ws.sync_edit_session(&record.id, false),
            Err(CoreError::EditSession(EditSessionError::Conflict { .. }))
        ));
        assert_eq!(fx.record().state, EditSessionState::Conflict);
        assert_eq!(fx.remote(), b"external");
        assert_eq!(
            std::fs::read(&record.temp_file).expect("read preserved local edit"),
            b"local"
        );
        let job = fx
            .ws
            .sync_edit_session(&record.id, true)
            .expect("queue forced publish");
        fx.settle(job);
        assert_eq!(fx.remote(), b"local");
        assert_eq!(fx.record().state, EditSessionState::Clean);
    }
}

#[test]
fn offline_read_and_publish_failures_preserve_bytes_and_allow_retry() {
    for op in [OpKind::Read, OpKind::Write] {
        let mut fx = Fixture::prompt();
        let record = fx.open();
        fx.vfs.schedule(
            FaultRule::fail(
                op,
                VfsError::Io {
                    message: "offline".into(),
                },
            )
            .on_path(&source()),
        );
        std::fs::write(&record.temp_file, "preserve").expect("save local edit");
        if let Ok(job) = fx.ws.sync_edit_session(&record.id, false) {
            fx.settle(job);
        }
        assert_eq!(fx.record().state, EditSessionState::SyncFailed);
        assert!(fx
            .record()
            .last_error
            .expect("failed write-back reason")
            .contains("offline"));
        assert_eq!(fx.vfs.fault_reports()[0].fired, 1);
        fx.vfs.clear_faults();
        assert_eq!(fx.remote(), b"original");
        assert_eq!(
            std::fs::read(&record.temp_file).expect("read preserved local edit"),
            b"preserve"
        );
        let job = fx
            .ws
            .sync_edit_session(&record.id, false)
            .expect("retry publish");
        fx.settle(job);
        assert_eq!(fx.record().state, EditSessionState::Clean);
    }
}

#[test]
fn oversized_and_read_only_sources_never_download_or_launch() {
    for (builder, limit, read_only) in [(builder(), 7, false), (builder().read_only(), 1024, true)]
    {
        let mut fx = Fixture::new(builder, RemoteEditSyncMode::Prompt, limit);
        let error = fx
            .ws
            .edit_file_with_editor(Some(source()), Some("test-editor"))
            .unwrap_err();
        if read_only {
            assert!(matches!(error, CoreError::EditorPathUnsupported { .. }));
            assert!(quickthorn_api::ApiError::from(error).action.is_some());
        } else {
            assert!(matches!(
                error,
                CoreError::EditSession(EditSessionError::SizeLimit { limit: 7, .. })
            ));
        }
        assert_eq!(fx.vfs.call_count(OpKind::Read), 0);
        assert!(fx.ws.edit_sessions().is_empty());
        assert!(fx.editor.launched().is_empty());
        assert!(!fx.root.path().join("sessions").exists());
    }
}

#[test]
fn reopen_reuses_copy_and_dirty_close_requires_discard_or_force() {
    let mut fx = Fixture::prompt();
    let record = fx.open();
    std::fs::write(&record.temp_file, "local").expect("save local edit");
    assert_eq!(fx.open().temp_file, record.temp_file);
    assert_eq!(fx.editor.launched()[0], fx.editor.launched()[1]);
    assert!(matches!(
        fx.ws.close_edit_session(&record.id, false),
        Err(CoreError::EditSession(EditSessionError::Dirty { .. }))
    ));
    assert!(fx.ws.has_dirty_edit_sessions());
    fx.ws
        .discard_edit_session(&record.id)
        .expect("discard local edits");
    assert_eq!(
        std::fs::read(&record.temp_file).expect("read restored copy"),
        b"original"
    );
    fx.ws
        .close_edit_session(&record.id, false)
        .expect("close restored session");
    assert!(!record
        .temp_file
        .parent()
        .expect("private directory")
        .exists());
    let second = fx.open();
    std::fs::write(&second.temp_file, "discard by force").expect("save second local edit");
    fx.ws
        .close_edit_session(&second.id, true)
        .expect("force close");
    assert!(!second
        .temp_file
        .parent()
        .expect("private directory")
        .exists());
}

#[test]
fn startup_sweeps_clean_orphans_and_loads_dirty_ones() {
    let mut fx = Fixture::prompt();
    let base = fx.root.path().join("recovery");
    for id in ["clean", "dirty"] {
        let file = create_private_session_file(
            &base,
            id,
            "notes.txt",
            "/notes.txt",
            None,
            8,
            None,
            1024,
            &b"original"[..],
        )
        .expect("materialize a crash fixture");
        if id == "dirty" {
            std::fs::write(file.file_path, "recover me").expect("save orphaned local edit");
        }
    }
    let report = fx
        .ws
        .set_edit_sessions_dir(base.clone())
        .expect("scan crash leftovers");
    assert_eq!(report.swept_clean, ["clean"]);
    assert!(!base.join("clean").exists());
    assert_eq!(fx.record().state, EditSessionState::RecoveredDirty);
    assert_eq!(
        std::fs::read(fx.record().temp_file).expect("read recovered edit"),
        b"recover me"
    );
}
