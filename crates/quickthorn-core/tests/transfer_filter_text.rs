#![allow(clippy::unwrap_used, reason = "Test fixture setup must succeed")]

use std::sync::Arc;

use quickthorn_api::{ApiErrorKind, Command, JobState, PaneSide, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, SettingsStore, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

fn parse(text: &str, match_case: bool) -> Result<QueryResult, quickthorn_api::ApiError> {
    handle_query(
        None,
        &build_registry().unwrap(),
        &default_keymap().unwrap(),
        Query::ParseTransferFilter {
            text: text.into(),
            match_case,
        },
    )
}

#[test]
fn parses_quoted_patterns_and_folder_markers_without_a_workspace() {
    let result = parse(
        r#"*.rs;"My Notes*.md" | *.bak "build output"/ target\ "a|b""#,
        true,
    )
    .unwrap();
    let QueryResult::TransferFilter(filter) = result else {
        panic!("expected parsed filter");
    };
    assert_eq!(filter.include, ["*.rs", "My Notes*.md"]);
    assert_eq!(filter.exclude_files, ["*.bak", "a|b"]);
    assert_eq!(filter.exclude_folders, ["build output", "target"]);
    assert!(filter.match_case);
}

#[test]
fn rejects_syntax_and_names_the_offending_pattern() {
    for (input, item) in [("*.rs | a | b", "|"), ("\"unfinished", "unfinished")] {
        let error = parse(input, false).unwrap_err();
        assert_eq!(error.kind, ApiErrorKind::InvalidArguments);
        assert!(error.reason.contains(item), "{error:?}");
    }

    let too_many = vec!["*"; quickthorn_api::FIND_MAX_EXCLUDE_PATTERNS + 1].join(" ");
    let too_long = "x".repeat(quickthorn_api::FIND_EXCLUDE_PATTERN_MAX_BYTES + 1);
    for (input, field, index) in [
        (
            too_many,
            "include",
            quickthorn_api::FIND_MAX_EXCLUDE_PATTERNS,
        ),
        (too_long, "include", 0),
        ("| a/b/".into(), "exclude_folders", 0),
        ("\"\"".into(), "include", 0),
    ] {
        let error = parse(&input, false).unwrap_err();
        assert_eq!(
            error.kind,
            ApiErrorKind::InvalidTransferPattern {
                field: field.into(),
                index
            }
        );
    }
}

fn command(workspace: &mut Workspace, command: Value) -> Option<QueryResult> {
    handle_command(
        workspace,
        &build_registry().unwrap(),
        serde_json::from_value::<Command>(command).unwrap(),
    )
    .unwrap()
}

fn wait_for_selection(workspace: &Workspace) {
    while !workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
}

#[test]
fn review4_filtered_confirmation_preserves_excluded_marks() {
    let root = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(root.path().join("settings.toml"));
    std::fs::write(store.path(), "version = 1\n[transfer]\nverify = true\n").unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file_with_content("/src/keep.rs", b"keep")
            .file_with_content("/src/skip.log", b"skip")
            .build(),
    );
    let source = VPath::parse("/src").unwrap();
    let _held_watch = vfs.watch_script(&source);
    let destination = VPath::parse("/out").unwrap();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut workspace =
        Workspace::new_with_settings(mounts, source, destination, Some(store)).unwrap();
    wait_for_selection(&workspace);
    workspace.select_all().unwrap();
    let engine = Arc::new(quickthorn_ops::Engine::new(
        vfs.clone(),
        workspace.job_event_sink(),
    ));
    workspace.attach_engine(engine.clone());

    let draft = workspace
        .prepare_transfer(quickthorn_api::TransferOperation::Copy)
        .unwrap();
    let preview = workspace
        .prepare_transfer_validation(draft.capture, "/out".into())
        .perform();
    assert!(workspace
        .finish_transfer_validation(preview)
        .refusal
        .is_none());
    let speed = quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT * 4;
    let Some(QueryResult::TransferConfirmation(result)) = command(
        &mut workspace,
        json!({"ConfirmTransfer": {
            "capture": draft.capture, "destination": "/out", "interpretation": "Directory",
            "options": {"filter": {"include": ["*.rs"]}, "verify": false, "speed_limit": speed},
        }}),
    ) else {
        panic!("expected a confirmation");
    };
    let id = result.job.unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let options = engine.job(id).unwrap().transfer_options;
    assert!(!options.verify);
    assert_eq!(options.speed_limit, Some(speed));
    assert_eq!(options.filter.unwrap().include, ["*.rs"]);
    assert!(vfs.metadata(&VPath::parse("/out/keep.rs").unwrap()).is_ok());
    assert!(vfs
        .metadata(&VPath::parse("/out/skip.log").unwrap())
        .is_err());

    let reports = workspace.reconcile_completed_operations();
    let reports = reports
        .iter()
        .filter(|report| report.job == id)
        .collect::<Vec<_>>();
    let [report] = reports.as_slice() else {
        panic!("expected one reconciliation for the copy, got {reports:?}");
    };
    let tab = workspace.column(PaneSide::Left).active().file().unwrap();
    let (ids, _) = tab.session().resolve_basenames(&["keep.rs", "skip.log"]);
    let copied = [ids[0].unwrap()];
    let excluded = [ids[1].unwrap()];
    assert!(copied.iter().all(|id| !tab.selection().contains(id)));
    assert!(excluded.iter().all(|id| tab.selection().contains(id)));
    assert_eq!(report.succeeded, copied.len() as u64);
    assert_eq!(report.retained, excluded.len() as u64);
    assert_eq!(report.cleared, copied.len() as u64);

    let Some(QueryResult::JobQueued(id)) = command(
        &mut workspace,
        json!({"SubmitJob": {"submission": {"CopyTo": {
            "source": "/src/skip.log", "target": "/out/default.log",
        }}, "conflict": "Fail"}}),
    ) else {
        panic!("expected an exact-target copy");
    };
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let job = engine.job(id).unwrap();
    assert!(job.transfer_options.verify);
    assert_eq!(job.verified_files, ["/src/skip.log"].len() as u64);
}

#[test]
fn internal_drop_and_native_import_use_the_saved_verify_default() {
    let root = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(root.path().join("settings.toml"));
    std::fs::write(store.path(), "version = 1\n[transfer]\nverify = true\n").unwrap();
    let src = root.path().join("src");
    let out = root.path().join("out");
    let import = root.path().join("import.txt");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&out).unwrap();
    std::fs::write(src.join("drop.txt"), b"pane drop").unwrap();
    std::fs::write(&import, b"clipboard or OS drop").unwrap();
    let destination = VPath::from_os_path(&out).unwrap();
    let mut workspace = Workspace::new_with_settings(
        MountTable::platform_local(),
        VPath::from_os_path(&src).unwrap(),
        destination.clone(),
        Some(store),
    )
    .unwrap();
    wait_for_selection(&workspace);
    workspace.select_all().unwrap();
    let engine = Arc::new(quickthorn_ops::Engine::new(
        workspace.vfs_provider(),
        workspace.job_event_sink(),
    ));
    workspace.attach_engine(engine.clone());

    let captured_destination = json!({
        "pane": "right",
        "tab": workspace.column(PaneSide::Right).active().id(),
        "path": destination.to_string(),
    });
    command(
        &mut workspace,
        json!({"Execute": {
            "id": "file.copy", "args": {"destination": captured_destination},
        }}),
    );
    let drop = engine.jobs()[0].id;
    let Some(QueryResult::JobQueued(paste)) = command(
        &mut workspace,
        json!({"ImportFiles": {
            "destination": captured_destination, "sources": [import], "intent": "Copy",
            "conflict": "Fail",
        }}),
    ) else {
        panic!("expected an import job");
    };
    for (job, name, contents) in [
        (drop, "drop.txt", b"pane drop".as_slice()),
        (paste, "import.txt", b"clipboard or OS drop".as_slice()),
    ] {
        assert_eq!(engine.wait(job), Some(JobState::Completed));
        assert!(engine.job(job).unwrap().transfer_options.verify);
        assert_eq!(engine.job(job).unwrap().verified_files, [name].len() as u64);
        assert_eq!(std::fs::read(out.join(name)).unwrap(), contents);
    }
}

#[test]
fn review4_filtered_move_keeps_pending_cut_for_a_partial_folder() {
    let native = tempfile::tempdir().unwrap();
    let src = native.path().join("src");
    let dst = native.path().join("dst");
    std::fs::create_dir_all(src.join("folder")).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("folder/keep.rs"), b"nested").unwrap();
    std::fs::write(src.join("folder/skip.log"), b"excluded").unwrap();
    std::fs::write(src.join("file.rs"), b"whole").unwrap();
    let destination = VPath::from_os_path(&dst).unwrap();
    let mut workspace = Workspace::new(
        MountTable::platform_local(),
        VPath::from_os_path(&src).unwrap(),
        destination.clone(),
    )
    .unwrap();
    wait_for_selection(&workspace);
    workspace.select_all().unwrap();
    let tab = workspace.column(PaneSide::Left).active();
    let tab_id = tab.id();
    let (ids, _) = tab
        .file()
        .unwrap()
        .session()
        .resolve_basenames(&["file.rs", "folder"]);
    command(
        &mut workspace,
        json!({"Execute": {"id": "file.clipboard_cut", "args": null}}),
    );
    assert_eq!(workspace.pending_cut_entries(tab_id).len(), ids.len());
    let offer = workspace.clipboard_offer().unwrap();

    let engine = Arc::new(quickthorn_ops::Engine::new(
        workspace.vfs_provider(),
        workspace.job_event_sink(),
    ));
    workspace.attach_engine(engine.clone());
    // macOS can report the files made above only now, and that listing refresh
    // makes the prepared move out of date. Ask again then, as the dialog does.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let job = loop {
        let draft = workspace
            .prepare_transfer(quickthorn_api::TransferOperation::Move)
            .unwrap();
        let Some(QueryResult::TransferConfirmation(result)) = command(
            &mut workspace,
            json!({"ConfirmTransfer": {
                "capture": draft.capture, "destination": destination.display(), "interpretation": "Directory",
                "options": {"filter": {"include": ["*.rs"]}},
            }}),
        ) else {
            panic!("expected a confirmation");
        };
        if let Some(job) = result.job {
            break job;
        }
        assert_eq!(
            result.validation.refusal,
            Some(quickthorn_api::TransferRefusal::StaleCapture)
        );
        assert!(
            std::time::Instant::now() < deadline,
            "the listing never settled"
        );
        wait_for_selection(&workspace);
    };
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(!src.join("file.rs").exists());
    assert_eq!(
        std::fs::read(src.join("folder/skip.log")).unwrap(),
        b"excluded"
    );
    assert_eq!(
        std::fs::read(dst.join("folder/keep.rs")).unwrap(),
        b"nested"
    );
    workspace.reconcile_completed_operations();
    // The folder keeps its Cut mark. Windows can also report the folder itself
    // as changed, and then the mark is dropped rather than put on a new row.
    let pending = workspace.pending_cut_entries(tab_id);
    assert!(
        pending == [ids[1].unwrap()] || (cfg!(windows) && pending.is_empty()),
        "{pending:?}"
    );
    assert_eq!(workspace.clipboard_offer(), Some(offer));
}

#[test]
fn review5_preview_marks_cached_network_volume_remote() {
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, VolumeKind,
    };

    struct NetworkVolume(std::path::PathBuf);
    impl DriveProbe for NetworkVolume {
        fn probe(&self) -> DriveSnapshot {
            DriveSnapshot {
                entries: vec![DriveEntry {
                    root: self.0.clone(),
                    label: "Network".into(),
                    kind: VolumeKind::Network,
                    media: MediaKind::Unknown,
                    access: DriveAccess::Reachable,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: None,
                }],
                errors: vec![],
            }
        }
    }

    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("source");
    let local = fixture.path().join("local");
    let volume = fixture.path().join("mapped");
    let remote = volume.join("destination");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&local).unwrap();
    std::fs::create_dir_all(&remote).unwrap();
    std::fs::write(source.join("source.txt"), b"transfer source").unwrap();
    let root = VPath::from_os_path(&source).unwrap();
    let mut workspace = Workspace::new(MountTable::platform_local(), root.clone(), root).unwrap();
    let drives = DriveCache::new(Box::new(NetworkVolume(volume)));
    drives.read();
    workspace.set_drive_cache(drives);
    wait_for_selection(&workspace);
    workspace.select_all().unwrap();
    let draft = workspace
        .prepare_transfer(quickthorn_api::TransferOperation::Copy)
        .unwrap();

    for (folder, expected) in [(remote, true), (local, false)] {
        let destination = VPath::from_os_path(&folder).unwrap().display();
        let preview = workspace
            .prepare_transfer_validation(draft.capture, destination)
            .perform();
        let preview = workspace.finish_transfer_validation(preview);
        assert!(preview.refusal.is_none(), "{preview:?}");
        assert_eq!(preview.destination_remote, Some(expected), "{folder:?}");
    }
}

#[test]
fn review4_preview_reports_verify_availability() {
    let local = tempfile::tempdir().unwrap();
    let local_path = VPath::from_os_path(local.path()).unwrap();
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/out")
            .dir("/src")
            .file_with_content("/src/file.txt", b"contents")
            .with_staged_readback(false)
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Sftp),
    );
    let mut mounts = MountTable::platform_local();
    let remote = VPath::parse("/review4-remote").unwrap();
    mounts.mount(remote, fake);
    let mut workspace = Workspace::new(
        mounts,
        VPath::parse("/review4-remote/src").unwrap(),
        local_path.clone(),
    )
    .unwrap();
    wait_for_selection(&workspace);
    workspace.select_all().unwrap();
    let draft = workspace
        .prepare_transfer(quickthorn_api::TransferOperation::Copy)
        .unwrap();
    for (destination, expected_verify, remote) in [
        (
            "/review4-remote/out".to_owned(),
            json!({"Unavailable": {"reason": "StagedReadbackUnsupported"}}),
            true,
        ),
        (local_path.display(), json!("Available"), false),
    ] {
        let preview = workspace
            .prepare_transfer_validation(draft.capture, destination)
            .perform();
        let preview = workspace.finish_transfer_validation(preview);
        assert!(preview.refusal.is_none(), "{preview:?}");
        let wire = serde_json::to_value(preview).unwrap();
        assert_eq!(wire["verify"], expected_verify);
        assert_eq!(wire["destination_remote"], remote);
    }
}
