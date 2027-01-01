//! Core & API integration tests for `file.change_attributes`, `file.split`,
//! `file.combine`, and `Query::LocationCapabilities` (Group 3, task 3.1).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_api::{
    ApiError, ApiErrorKind, ChangeAttributesArgs, CombineFilesArgs, Command, JobInfo, JobState,
    LocationCapabilities, PaneSide, Query, QueryResult, SplitFileArgs, SplitManifestKind,
    VPathRepr, WindowResult,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Category, Keymap, Registry,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    ListOptions, LocalProvider, MountTable, VPath, VfsProvider, ZipArchiveProvider,
};
use serde_json::{json, Value};

const LEFT: &str = "/left";
const RIGHT: &str = "/right";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn names(provider: &dyn VfsProvider, dir: &str) -> BTreeSet<String> {
    provider
        .list(&vp(dir), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect()
}

fn read_bytes(provider: &dyn VfsProvider, path: &str) -> Vec<u8> {
    provider
        .read(&vp(path))
        .expect("read must open")
        .read_to_end()
        .expect("read must drain")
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

fn pattern_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(31) ^ (i >> 3)) & 0xff) as u8)
        .collect()
}

struct Panel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    vfs: Arc<FakeVfs>,
}

impl Panel {
    fn open_with(vfs: Arc<FakeVfs>) -> Self {
        let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::clone(&provider));

        let mut ws = Workspace::new(table, vp(LEFT), vp(RIGHT)).expect("workspace must open");
        let engine = quickthorn_ops::Engine::new(provider, ws.job_event_sink());
        ws.attach_engine(Arc::new(engine));

        let mut panel = Self {
            ws,
            registry: build_registry().expect("registry must build"),
            keymap: default_keymap().expect("default keymap"),
            vfs,
        };
        panel.wait_listed();
        panel
    }

    fn open_default() -> Self {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir(LEFT)
                .dir(RIGHT)
                .dir("/left/sub")
                .file_with_content("/left/alpha.txt", b"alpha-body".to_vec())
                .file_with_content("/left/beta.txt", b"beta-body".to_vec())
                .file_with_content("/left/sub/child.txt", b"child-body".to_vec())
                .file_with_content("/left/movie.bin", pattern_bytes(256_000))
                .build(),
        );
        Self::open_with(vfs)
    }

    fn ask(&mut self, query: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
            .expect("query must succeed")
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<(), ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
        .map(|_| ())
    }

    fn wait_listed(&mut self) {
        let tabs: Vec<_> = match self.ask(Query::Workspace) {
            QueryResult::Workspace(snap) => [snap.left.tabs, snap.right.tabs]
                .into_iter()
                .flatten()
                .map(|t| t.tab)
                .collect(),
            other => panic!("unexpected workspace reply: {other:?}"),
        };
        for tab in tabs {
            until("initial listing", || {
                matches!(
                    self.ask(Query::ListWindow {
                        tab,
                        offset: 0,
                        len: 64,
                    }),
                    QueryResult::Window(WindowResult { complete: true, .. })
                )
            });
        }
    }

    fn focus(&mut self, side: PaneSide, target: &str) {
        let snap = match self.ask(Query::Workspace) {
            QueryResult::Workspace(s) => s,
            other => panic!("unexpected workspace reply: {other:?}"),
        };
        if snap.active_side != side {
            self.exec("panel.switch", Value::Null).expect("switch");
        }
        let tab = match side {
            PaneSide::Left => snap.left.active_tab,
            PaneSide::Right => snap.right.active_tab,
        };
        let window = match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: 256,
        }) {
            QueryResult::Window(w) => w,
            other => panic!("unexpected window reply: {other:?}"),
        };
        let index = window
            .rows
            .iter()
            .position(|row| row.name == target)
            .unwrap_or_else(|| panic!("row `{target}` not found in {window:?}"));
        self.exec("cursor.to", json!({ "index": index }))
            .expect("cursor.to");
    }

    fn settle_jobs(&mut self) -> Vec<JobInfo> {
        until("all jobs settle", || match self.ask(Query::Jobs) {
            QueryResult::Jobs(jobs) => jobs.iter().all(settled),
            other => panic!("unexpected jobs reply: {other:?}"),
        });
        match self.ask(Query::Jobs) {
            QueryResult::Jobs(jobs) => jobs,
            other => panic!("unexpected jobs reply: {other:?}"),
        }
    }
}

#[test]
fn commands_are_registered_in_file_category_without_default_bindings() {
    let registry = build_registry().expect("registry");
    let listed = registry.enumerate();

    for (id, title) in [
        ("file.change_attributes", "Change Attributes"),
        ("file.split", "Split File"),
        ("file.combine", "Combine Files"),
    ] {
        let meta = listed
            .iter()
            .find(|m| m.id.as_str() == id)
            .unwrap_or_else(|| panic!("missing command `{id}`"));
        assert_eq!(meta.title, title);
        assert_eq!(meta.category, Category::File);
        assert_eq!(meta.default_binding, None);
    }

    let change_schema =
        schemars::gen::SchemaGenerator::default().into_root_schema_for::<ChangeAttributesArgs>();
    let split_schema =
        schemars::gen::SchemaGenerator::default().into_root_schema_for::<SplitFileArgs>();
    let combine_schema =
        schemars::gen::SchemaGenerator::default().into_root_schema_for::<CombineFilesArgs>();

    assert_eq!(
        listed
            .iter()
            .find(|m| m.id.as_str() == "file.change_attributes")
            .unwrap()
            .args_schema,
        change_schema
    );
    assert_eq!(
        listed
            .iter()
            .find(|m| m.id.as_str() == "file.split")
            .unwrap()
            .args_schema,
        split_schema
    );
    assert_eq!(
        listed
            .iter()
            .find(|m| m.id.as_str() == "file.combine")
            .unwrap()
            .args_schema,
        combine_schema
    );
}

#[test]
fn query_location_capabilities_reports_provider_flags_for_active_tab_explicit_path_and_archive() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(LEFT)
            .dir(RIGHT)
            .with_set_mtime(true)
            .with_set_windows_attrs(false)
            .with_set_posix_mode(true)
            .build(),
    );
    let mut panel = Panel::open_with(vfs);

    let active_caps = panel.ask(Query::LocationCapabilities { path: None });
    assert_eq!(
        active_caps,
        QueryResult::LocationCapabilities(LocationCapabilities {
            set_mtime: true,
            set_windows_attrs: false,
            create_symlink: true,
            create_hardlink: true,
            create_junction: true,
            set_posix_mode: true,
        })
    );

    let explicit_caps = panel.ask(Query::LocationCapabilities {
        path: Some(VPathRepr::from(RIGHT)),
    });
    assert_eq!(explicit_caps, active_caps);

    // Mount a real zip archive under /left/bundle.zip and verify capabilities_at returns all false.
    let tmp = tempfile::tempdir().expect("tempdir");
    let zip_path = tmp.path().join("bundle.zip");
    {
        let file = std::fs::File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file::<_, ()>("inside.txt", zip::write::FileOptions::default())
            .expect("start_file");
        writer.write_all(b"archived").expect("write");
        writer.finish().expect("finish");
    }

    let local = Arc::new(LocalProvider::new(tmp.path().to_path_buf()));
    let zip_provider = Arc::new(ZipArchiveProvider::new(
        Arc::clone(&local) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/bundle.zip"),
    ));
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), local.clone());
    table.mount(vp("/bundle.zip"), zip_provider);

    let mut ws = Workspace::new(table, vp("/"), vp("/")).expect("ws");
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    let archive_caps = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::LocationCapabilities {
            path: Some(VPathRepr::from("/bundle.zip/inside.txt")),
        },
    )
    .expect("archive capabilities query");
    assert_eq!(
        archive_caps,
        QueryResult::LocationCapabilities(LocationCapabilities {
            set_mtime: false,
            set_windows_attrs: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            set_posix_mode: false,
        })
    );
}

#[test]
fn change_attributes_updates_mtime_recursive_set_now_reference_and_rejects_invalid_args() {
    let mut panel = Panel::open_default();
    panel.focus(PaneSide::Left, "alpha.txt");

    // 1. Update mtime on focused entry and preserve contents.
    let target_mtime = 1_700_000_123_i64;
    panel
        .exec(
            "file.change_attributes",
            serde_json::to_value(ChangeAttributesArgs {
                mtime: Some(target_mtime),
                ..Default::default()
            })
            .unwrap(),
        )
        .expect("change_attributes mtime");
    let jobs = panel.settle_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].verb, "change-attributes");
    assert_eq!(jobs[0].state, JobState::Completed);
    assert_eq!(
        panel.vfs.metadata(&vp("/left/alpha.txt")).unwrap().mtime,
        Some(target_mtime)
    );
    assert_eq!(
        read_bytes(panel.vfs.as_ref(), "/left/alpha.txt"),
        b"alpha-body"
    );

    // 2. Copy mtime from reference_path onto beta.txt.
    panel
        .exec(
            "file.change_attributes",
            json!({
                "targets": ["/left/beta.txt"],
                "reference_path": "/left/alpha.txt"
            }),
        )
        .expect("change_attributes reference_path");
    let jobs = panel.settle_jobs();
    assert_eq!(jobs.last().unwrap().state, JobState::Completed);
    assert_eq!(
        panel.vfs.metadata(&vp("/left/beta.txt")).unwrap().mtime,
        Some(target_mtime)
    );

    // 3. set_now updates mtime to current wall-clock time.
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    panel
        .exec(
            "file.change_attributes",
            json!({
                "targets": ["/left/beta.txt"],
                "set_now": true
            }),
        )
        .expect("change_attributes set_now");
    let jobs = panel.settle_jobs();
    assert_eq!(jobs.last().unwrap().state, JobState::Completed);
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let beta_mtime = panel
        .vfs
        .metadata(&vp("/left/beta.txt"))
        .unwrap()
        .mtime
        .expect("beta mtime");
    assert!(
        beta_mtime >= before - 2 && beta_mtime <= after + 2,
        "set_now mtime {beta_mtime} outside [{before}, {after}]"
    );

    // 4. Recursive change updates directory and child.
    let rec_mtime = 1_650_000_000_i64;
    panel
        .exec(
            "file.change_attributes",
            json!({
                "targets": ["/left/sub"],
                "recursive": true,
                "mtime": rec_mtime
            }),
        )
        .expect("change_attributes recursive");
    let jobs = panel.settle_jobs();
    assert_eq!(jobs.last().unwrap().state, JobState::Completed);
    assert_eq!(
        panel.vfs.metadata(&vp("/left/sub")).unwrap().mtime,
        Some(rec_mtime)
    );
    assert_eq!(
        panel
            .vfs
            .metadata(&vp("/left/sub/child.txt"))
            .unwrap()
            .mtime,
        Some(rec_mtime)
    );

    // 5. Invalid argument refusals.
    for bad in [
        json!({}),
        json!({ "set_now": true, "mtime": 1_700_000_000 }),
        json!({ "set_now": true, "reference_path": "/left/alpha.txt" }),
        json!({ "reference_path": "/left/alpha.txt", "mtime": 1_700_000_000 }),
        json!({ "posix_mode": 0o10000 }),
    ] {
        let err = panel
            .exec("file.change_attributes", bad.clone())
            .expect_err("invalid args must be refused");
        assert_eq!(
            err.kind,
            ApiErrorKind::InvalidArguments,
            "expected InvalidArguments for {bad}, got {err:?}"
        );
    }
}

#[test]
fn change_attributes_on_archive_member_records_unsupported_and_leaves_zip_intact() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let zip_path = tmp.path().join("bundle.zip");
    {
        let file = std::fs::File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file::<_, ()>("inside.txt", zip::write::FileOptions::default())
            .expect("start_file");
        writer.write_all(b"immutable-archive-bytes").expect("write");
        writer.finish().expect("finish");
    }
    let original_zip = std::fs::read(&zip_path).expect("read original zip");

    let local = Arc::new(LocalProvider::new(tmp.path().to_path_buf()));
    let zip_provider = Arc::new(ZipArchiveProvider::new(
        Arc::clone(&local) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/bundle.zip"),
    ));
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), local);
    table.mount(vp("/bundle.zip"), zip_provider);

    let mut ws = Workspace::new(table, vp("/bundle.zip"), vp("/")).expect("ws");
    let provider = ws.vfs_provider();
    let engine = quickthorn_ops::Engine::new(provider, ws.job_event_sink());
    ws.attach_engine(Arc::new(engine));

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "file.change_attributes".into(),
            args: json!({
                "targets": ["/bundle.zip/inside.txt"],
                "mtime": 1_700_000_000
            }),
        },
    )
    .expect("archive change_attributes submits job");

    until("archive job settles", || {
        matches!(
            handle_query(Some(&mut ws), &registry, &keymap, Query::Jobs).unwrap(),
            QueryResult::Jobs(jobs) if jobs.len() == 1 && settled(&jobs[0])
        )
    });

    let jobs = match handle_query(Some(&mut ws), &registry, &keymap, Query::Jobs).unwrap() {
        QueryResult::Jobs(jobs) => jobs,
        other => panic!("unexpected jobs: {other:?}"),
    };
    assert!(
        matches!(
            jobs[0].state,
            JobState::Failed | JobState::CompletedWithErrors
        ),
        "archive attribute job must fail honestly, got {:?}",
        jobs[0].state
    );
    let errors = match handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::JobErrors {
            job: jobs[0].id,
            offset: 0,
            len: 16,
        },
    )
    .unwrap()
    {
        QueryResult::JobErrors(w) => w,
        other => panic!("unexpected errors: {other:?}"),
    };
    assert!(
        errors
            .errors
            .iter()
            .any(|e| e.reason.to_ascii_lowercase().contains("does not support")),
        "expected Unsupported per-item error, got {:?}",
        errors.errors
    );
    assert_eq!(
        std::fs::read(&zip_path).expect("read zip after"),
        original_zip,
        "archive bytes must remain unchanged"
    );
}

#[test]
fn split_and_combine_round_trip_and_validate_arguments_and_corruption() {
    let mut panel = Panel::open_default();
    let original = read_bytes(panel.vfs.as_ref(), "/left/movie.bin");
    panel.focus(PaneSide::Left, "movie.bin");

    // 1. Refuse part_size_bytes below 64 KiB.
    let err = panel
        .exec(
            "file.split",
            json!({
                "part_size_bytes": 1024,
                "manifest": "sha256"
            }),
        )
        .expect_err("part size < 64 KiB must fail");
    assert_eq!(err.kind, ApiErrorKind::InvalidArguments);

    // 2. Split focused movie.bin into inactive pane (/right) with sha256 manifest.
    panel
        .exec(
            "file.split",
            serde_json::to_value(SplitFileArgs {
                source: None,
                destination_dir: None,
                part_size_bytes: 102_400,
                manifest: SplitManifestKind::Sha256,
            })
            .unwrap(),
        )
        .expect("file.split dispatches");
    let jobs = panel.settle_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].verb, "split-file");
    assert_eq!(jobs[0].state, JobState::Completed);

    assert_eq!(
        names(panel.vfs.as_ref(), RIGHT),
        BTreeSet::from([
            "movie.bin.001".to_owned(),
            "movie.bin.002".to_owned(),
            "movie.bin.003".to_owned(),
            "movie.bin.sha256".to_owned(),
        ])
    );
    assert_eq!(
        read_bytes(panel.vfs.as_ref(), "/right/movie.bin.001").len(),
        102_400
    );
    assert_eq!(
        read_bytes(panel.vfs.as_ref(), "/right/movie.bin.002").len(),
        102_400
    );
    assert_eq!(
        read_bytes(panel.vfs.as_ref(), "/right/movie.bin.003").len(),
        51_200
    );

    // 3. Combine from starter with explicit destination into /left/rebuilt.bin.
    panel
        .exec(
            "file.combine",
            serde_json::to_value(CombineFilesArgs {
                starter: Some(VPathRepr::from("/right/movie.bin.001")),
                parts: Vec::new(),
                destination: Some(VPathRepr::from("/left/rebuilt.bin")),
                verify_manifest: true,
            })
            .unwrap(),
        )
        .expect("file.combine dispatches");
    let jobs = panel.settle_jobs();
    assert_eq!(jobs.last().unwrap().verb, "combine-files");
    assert_eq!(jobs.last().unwrap().state, JobState::Completed);
    assert_eq!(
        read_bytes(panel.vfs.as_ref(), "/left/rebuilt.bin"),
        original
    );

    // 4. Refuse specifying both starter and parts.
    let err = panel
        .exec(
            "file.combine",
            json!({
                "starter": "/right/movie.bin.001",
                "parts": ["/right/movie.bin.001"],
                "destination": "/left/both.bin"
            }),
        )
        .expect_err("starter + parts must fail");
    assert_eq!(err.kind, ApiErrorKind::InvalidArguments);

    // 5. Corrupt part .002 and verify combine fails before publishing destination.
    let mut corrupt = read_bytes(panel.vfs.as_ref(), "/right/movie.bin.002");
    corrupt[0] ^= 0xff;
    let mut handle = panel
        .vfs
        .write(&vp("/right/movie.bin.002"), Default::default())
        .expect("open corrupt write");
    handle.write_all(&corrupt).expect("write corrupt");
    handle.finish().expect("publish corrupt");

    panel
        .exec(
            "file.combine",
            json!({
                "starter": "/right/movie.bin.001",
                "destination": "/left/corrupt_out.bin",
                "verify_manifest": true
            }),
        )
        .expect("file.combine submits");
    let jobs = panel.settle_jobs();
    assert!(
        matches!(
            jobs.last().unwrap().state,
            JobState::Failed | JobState::CompletedWithErrors
        ),
        "corrupt combine must fail, got {:?}",
        jobs.last().unwrap().state
    );
    assert!(
        panel.vfs.metadata(&vp("/left/corrupt_out.bin")).is_err(),
        "corrupt combine must not publish destination"
    );
}

// Undo needs file identities that macOS does not give yet.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn split_undo_removes_parts_and_manifest_while_preserving_source() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let left_dir = tmp.path().join("left");
    let right_dir = tmp.path().join("right");
    let journal_dir = tmp.path().join("journal");
    std::fs::create_dir_all(&left_dir).expect("left");
    std::fs::create_dir_all(&right_dir).expect("right");
    std::fs::create_dir_all(&journal_dir).expect("journal_dir");
    let src_bytes = pattern_bytes(200_000);
    std::fs::write(left_dir.join("clip.bin"), &src_bytes).expect("write source");

    let local = Arc::new(LocalProvider::new(tmp.path().to_path_buf()));
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), local);

    let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("ws");
    let provider = ws.vfs_provider();
    let journal = quickthorn_ops::Journal::open(journal_dir.join("queue.jsonl")).expect("journal");
    let identity = quickthorn_ops::ProviderIdentity::new(
        provider
            .stable_undo_identity()
            .expect("local mount provides stable undo identity"),
    );
    let engine = quickthorn_ops::Engine::open_with_provider_identity(
        provider,
        identity,
        journal,
        ws.job_event_sink(),
    )
    .expect("durable engine");
    ws.attach_engine(Arc::new(engine));

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "file.split".into(),
            args: json!({
                "source": "/left/clip.bin",
                "destination_dir": "/right",
                "part_size_bytes": 102400,
                "manifest": "crc"
            }),
        },
    )
    .expect("split submits");

    until("split completes and undo is ready", || {
        matches!(
            handle_query(Some(&mut ws), &registry, &keymap, Query::Undo).unwrap(),
            QueryResult::Undo(info) if info.state == quickthorn_api::UndoState::Ready
        )
    });
    assert!(right_dir.join("clip.bin.001").exists());
    assert!(right_dir.join("clip.bin.002").exists());
    assert!(right_dir.join("clip.bin.crc").exists());

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "file.undo".into(),
            args: Value::Null,
        },
    )
    .expect("undo submits");

    until("undo completes", || {
        matches!(
            handle_query(Some(&mut ws), &registry, &keymap, Query::Jobs).unwrap(),
            QueryResult::Jobs(jobs) if jobs.len() == 2 && jobs[1].state == JobState::Completed
        )
    });

    assert!(!right_dir.join("clip.bin.001").exists());
    assert!(!right_dir.join("clip.bin.002").exists());
    assert!(!right_dir.join("clip.bin.crc").exists());
    assert_eq!(std::fs::read(left_dir.join("clip.bin")).unwrap(), src_bytes);
}

#[test]
fn combine_multi_select_orders_four_digit_parts_by_numeric_index() {
    let part_999 = b"part-0999-bytes".to_vec();
    let part_1000 = b"part-1000-bytes".to_vec();
    let mut expected = part_999.clone();
    expected.extend_from_slice(&part_1000);

    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(LEFT)
            .dir(RIGHT)
            .file_with_content("/left/movie.bin.999", part_999)
            .file_with_content("/left/movie.bin.1000", part_1000)
            .build(),
    );
    let mut panel = Panel::open_with(vfs);

    // Select both .1000 and .999 in the active left pane.
    panel.focus(PaneSide::Left, "movie.bin.1000");
    panel
        .exec("select.toggle", Value::Null)
        .expect("select .1000");
    panel.focus(PaneSide::Left, "movie.bin.999");
    panel
        .exec("select.toggle", Value::Null)
        .expect("select .999");

    // Combine with no explicit starter/parts and omitted destination (defaults to /right/movie.bin).
    panel
        .exec("file.combine", json!({}))
        .expect("file.combine multi-select dispatches");
    let jobs = panel.settle_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].verb, "combine-files");
    assert_eq!(jobs[0].state, JobState::Completed);
    assert_eq!(
        read_bytes(panel.vfs.as_ref(), "/right/movie.bin"),
        expected,
        "multi-select combine must order .999 before .1000 by numeric part index"
    );
}

#[test]
fn link_contract_workspace_windows_do_no_link_work_and_command_uses_other_panel() {
    use quickthorn_testkit::OpKind;
    let mut panel = Panel::open_default();
    // Workspace opening validates the two starting directories once each.
    let baseline = panel.vfs.call_count(OpKind::Metadata);
    assert_eq!(baseline, 2);
    panel.focus(PaneSide::Left, "alpha.txt");
    assert_eq!(panel.vfs.call_count(OpKind::Metadata), baseline);
    for op in [
        OpKind::CreateLink,
        OpKind::RemoveLink,
        OpKind::MetadataNoFollow,
    ] {
        assert_eq!(panel.vfs.call_count(op), 0, "{op:?}");
    }
    let options = panel.ask(Query::LinkOptions);
    let QueryResult::LinkOptions(first) = options else {
        panic!("missing options")
    };
    assert!(
        matches!(panel.ask(Query::LinkOptions), QueryResult::LinkOptions(second) if second == first)
    );
    assert_eq!(panel.vfs.call_count(OpKind::CreateLink), 0);
    for args in [
        json!({"name":"../escape"}),
        json!({"kind":"hardlink","target_form":"relative"}),
    ] {
        assert!(panel.exec("file.create_link", args).is_err());
    }
    assert!(panel.settle_jobs().is_empty());
    panel
        .exec(
            "file.create_link",
            json!({"kind":"hardlink","name":"alias"}),
        )
        .unwrap();
    let jobs = panel.settle_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].state, JobState::Completed);
    assert_eq!(
        read_bytes(panel.vfs.as_ref(), "/right/alias"),
        b"alpha-body"
    );
}
