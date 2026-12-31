#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{FileSource, PaneSide, RecordedTransferSource, TransferOperation};
use quickthorn_core::Workspace;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use std::sync::Arc;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

fn fixture() -> Workspace {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .file("/left/other", 91)
            .file("/right/a", 7)
            .file("/right/b", 13)
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), provider);
    let ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        while !ws
            .column(side)
            .active()
            .file()
            .expect("file")
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    ws
}

fn source(ws: &Workspace) -> FileSource {
    let tab = ws.column(PaneSide::Right).active();
    let window = tab.file().expect("file").query_window(0, 10);
    FileSource {
        source_id: window.source_id,
        pane: PaneSide::Right,
        tab: tab.id(),
        generation: window.generation,
        fallback_index: Some(1),
    }
}

#[test]
fn drag_export_and_retained_facts_share_one_capture_after_source_changes() {
    let mut ws = fixture();
    ws.set_active_side(PaneSide::Right);
    ws.select_all().expect("chosen source");
    ws.set_active_side(PaneSide::Left);
    let file_source = source(&ws);
    let window = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file")
        .query_window(0, 10);
    let expected_bytes: u64 = window.rows.iter().map(|row| row.size).sum();
    let (draft, export) = ws
        .capture_recorded_file_export(file_source, false)
        .expect("one capture");
    assert_eq!(draft.count, export.entries.len() as u64);
    assert_eq!(draft.total_bytes, Some(expected_bytes));
    assert_eq!(
        export
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        ["/right/a", "/right/b"]
    );
    assert!(export.entries.iter().all(|entry| entry.os_path.is_none()));
    assert_eq!(ws.active_side(), PaneSide::Left);
    ws.set_active_side(PaneSide::Right);
    ws.clear_selection().expect("change source selection");
    ws.refresh().expect("replace source listing");
    let attached = ws
        .prepare_recorded_transfer(
            TransferOperation::Move,
            RecordedTransferSource::Retained {
                capture: draft.capture,
            },
            "/left/".into(),
        )
        .expect("same retained owner");
    assert_eq!(attached.capture, draft.capture);
    assert_eq!(attached.count, draft.count);
    assert_eq!(attached.total_bytes, draft.total_bytes);
    assert_eq!(attached.operation, TransferOperation::Move);
    assert!(ws
        .prepare_recorded_transfer(
            TransferOperation::Copy,
            RecordedTransferSource::Retained {
                capture: draft.capture
            },
            "/left/".into()
        )
        .is_err());
    let outcome = ws
        .prepare_transfer_validation(attached.capture, "/left/".into())
        .perform();
    assert_eq!(ws.finish_transfer_validation(outcome).refusal, None);
}

#[test]
fn failed_native_projection_does_not_reserve_a_capture_and_foreign_retained_is_refused() {
    let mut ws = fixture();
    assert!(ws.capture_recorded_file_export(source(&ws), true).is_err());
    let (draft, _) = ws
        .capture_recorded_file_export(source(&ws), false)
        .expect("projection failure released");
    let mut foreign = fixture();
    assert!(foreign
        .prepare_recorded_transfer(
            TransferOperation::Move,
            RecordedTransferSource::Retained {
                capture: draft.capture
            },
            "/left/".into()
        )
        .is_err());
    assert!(ws.capture_recorded_file_export(source(&ws), false).is_err());
    ws.release_transfer(draft.capture);
    assert!(ws.capture_recorded_file_export(source(&ws), false).is_ok());
}

#[test]
fn native_projection_and_confirmed_job_use_original_rows_after_marks_and_listing_change() {
    let temp = tempfile::tempdir().expect("native provider fixture");
    let source_dir = temp.path().join("source");
    let output_dir = temp.path().join("output");
    std::fs::create_dir(&source_dir).expect("source directory");
    std::fs::create_dir(&output_dir).expect("output directory");
    for (name, bytes) in [
        ("a", "first recorded bytes"),
        ("b", "second recorded payload"),
        ("c", "new marks must not win"),
    ] {
        std::fs::write(source_dir.join(name), bytes).expect("native source");
    }
    let root = VPath::from_os_path(temp.path()).expect("mount path");
    let src = VPath::from_os_path(&source_dir).expect("source path");
    let out = VPath::from_os_path(&output_dir).expect("destination path");
    let mut mounts = MountTable::new();
    mounts.mount(
        root,
        Arc::new(quickthorn_vfs::LocalProvider::new(temp.path().to_owned())),
    );
    let mut ws = Workspace::new(mounts, out.clone(), src).expect("workspace");
    while !ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("source pane")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.set_active_side(PaneSide::Right);
    let window = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file")
        .query_window(0, 20);
    for name in ["a", "b"] {
        let index = window
            .rows
            .iter()
            .position(|row| row.name == name)
            .expect("source row");
        ws.toggle_selection_at(index as u64).expect("mark source");
    }
    let (draft, export) = ws
        .capture_recorded_file_export(source(&ws), true)
        .expect("atomic native capture");
    let expected_paths = [source_dir.join("a"), source_dir.join("b")]
        .into_iter()
        .map(|path| {
            dunce::canonicalize(path)
                .expect("native canonical fixture path")
                .to_str()
                .expect("fixture native text")
                .to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        export
            .entries
            .iter()
            .map(|row| row.os_path.clone().expect("native projection"))
            .collect::<Vec<_>>(),
        expected_paths
    );
    ws.clear_selection().expect("replace marks");
    let index = window
        .rows
        .iter()
        .position(|row| row.name == "c")
        .expect("different row");
    ws.toggle_selection_at(index as u64)
        .expect("different mark");
    ws.refresh().expect("replace listing");
    let destination = format!("{}/", out.display());
    let attached = ws
        .prepare_recorded_transfer(
            TransferOperation::Copy,
            RecordedTransferSource::Retained {
                capture: draft.capture,
            },
            destination.clone(),
        )
        .expect("attach original capture");
    assert_eq!(attached.capture, draft.capture);
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            ws.vfs_provider(),
            quickthorn_ops::ProviderIdentity::new("native:recorded-drag"),
            quickthorn_ops::Journal::open(temp.path().join("queue.jsonl")).expect("journal"),
            ws.job_event_sink(),
        )
        .expect("engine"),
    );
    ws.attach_engine(engine.clone());
    assert!(
        engine.jobs().is_empty(),
        "recording and attaching never submit"
    );
    let result = quickthorn_core::handle_command(
        &mut ws,
        &quickthorn_core::build_registry().expect("registry"),
        quickthorn_api::Command::ConfirmTransfer {
            options: Default::default(),
            alias_expectation: None,
            capture: attached.capture,
            destination,
            interpretation: quickthorn_api::TransferInterpretation::Directory,
        },
    )
    .expect("confirm");
    let Some(quickthorn_api::QueryResult::TransferConfirmation(confirmation)) = result else {
        panic!("confirmation result")
    };
    assert_eq!(confirmation.validation.refusal, None);
    let job = confirmation.job.expect("exactly one confirmation job");
    for _ in quickthorn_testkit::tries() {
        if engine.job(job).expect("job").state.is_terminal() {
            break;
        }
        std::thread::yield_now();
    }
    assert!(engine.job(job).expect("job").state.is_terminal());
    assert_eq!(engine.jobs().len(), 1);
    for name in ["a", "b"] {
        assert_eq!(
            std::fs::read(output_dir.join(name)).expect("recorded bytes landed"),
            std::fs::read(source_dir.join(name)).expect("copy source remains")
        );
    }
    assert!(
        !output_dir.join("c").exists(),
        "new marks must not replace original frozen set"
    );
}
