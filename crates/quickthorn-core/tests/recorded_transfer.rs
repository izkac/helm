//! Recorded preparation through the real serialized headless query boundary.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{ApiError, Query, QueryResult};
use quickthorn_core::{build_registry, default_keymap, handle_query, PaneSide, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

fn fixture() -> (Workspace, Arc<FakeVfs>) {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .file("/left/ignored", 91)
            .file("/right/first", 7)
            .file("/right/second", 13)
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), provider.clone());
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
    (ws, provider)
}

fn query(ws: Option<&mut Workspace>, value: Value) -> Result<QueryResult, ApiError> {
    let query: Query = serde_json::from_value(value).expect("production query decodes");
    handle_query(
        ws,
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        query,
    )
}

fn pane_source(ws: &Workspace, side: PaneSide) -> Value {
    let tab = ws.column(side).active();
    let window = tab.file().expect("file").query_window(0, 10);
    json!({"kind":"pane", "source":{"source_id":window.source_id,"pane":side,
        "tab":tab.id(),"generation":window.generation,"fallback_index":1}})
}

fn prepare(ws: &mut Workspace, source: Value, destination: &str) -> Result<QueryResult, ApiError> {
    query(
        Some(ws),
        json!({"PrepareRecordedTransfer":{"operation":"Move", "source":source,"destination":destination}}),
    )
}

#[test]
fn recorded_query_captures_inactive_pane_facts_without_metadata() {
    let (mut ws, provider) = fixture();
    ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(
        ws.vfs_provider(),
        ws.job_event_sink(),
    )));
    let before_jobs = format!("{:?}", ws.engine().expect("engine").jobs());
    let before_source = provider.inspect(&path("/right")).expect("source snapshot");
    let source = pane_source(&ws, PaneSide::Right);
    let expected_bytes = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file")
        .query_window(0, 10)
        .rows[1]
        .size;
    provider.schedule(FaultRule::delay(
        OpKind::Metadata,
        std::time::Duration::ZERO,
    ));
    let result =
        serde_json::to_value(prepare(&mut ws, source, "/left/").expect("recorded preparation"))
            .expect("draft");
    let draft = &result["TransferDraft"];
    assert_eq!(draft["count"], 1);
    assert_eq!(draft["total_bytes"], expected_bytes);
    assert_eq!(
        draft["origin"],
        json!({"kind":"pane","pane":PaneSide::Right})
    );
    assert_eq!(draft["destination"], "/left/");
    assert!(provider
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    assert_eq!(ws.active_side(), PaneSide::Left);
    assert_eq!(
        format!("{:?}", ws.engine().expect("engine").jobs()),
        before_jobs
    );
    assert_eq!(
        provider.inspect(&path("/right")).expect("unchanged source"),
        before_source
    );
}

fn draft(result: QueryResult) -> quickthorn_api::TransferDraft {
    let QueryResult::TransferDraft(draft) = result else {
        panic!("transfer draft");
    };
    draft
}

#[test]
fn recorded_selection_wins_fallback_and_survives_later_pane_changes() {
    let (mut ws, _) = fixture();
    ws.set_active_side(PaneSide::Right);
    ws.select_all().expect("mark right files");
    ws.set_active_side(PaneSide::Left);
    let mut source = pane_source(&ws, PaneSide::Right);
    source["source"]["fallback_index"] = json!(999);
    let window = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("right")
        .query_window(0, 10);
    let content_rows: Vec<_> = window.rows.iter().filter(|row| !row.is_parent).collect();
    let expected_bytes: u64 = content_rows.iter().map(|row| row.size).sum();
    let captured = draft(prepare(&mut ws, source, "/left/").expect("record selected files"));
    assert_eq!(captured.count, content_rows.len() as u64);
    assert_eq!(captured.total_bytes, Some(expected_bytes));
    ws.set_active_side(PaneSide::Right);
    ws.clear_selection().expect("change marks after recording");
    ws.cursor_first().expect("change cursor");
    let probe = ws
        .prepare_transfer_validation(captured.capture, "/left/".into())
        .perform();
    assert_eq!(ws.finish_transfer_validation(probe).refusal, None);
}

#[test]
fn recorded_stale_empty_invalid_fallback_and_no_workspace_are_typed() {
    let (mut ws, _) = fixture();
    let source = pane_source(&ws, PaneSide::Right);
    for field in ["source_id", "generation", "tab"] {
        let mut stale = source.clone();
        stale["source"][field] = json!(u64::MAX);
        assert_eq!(
            prepare(&mut ws, stale, "/left/")
                .expect_err("stale identity")
                .kind,
            quickthorn_api::ApiErrorKind::ContextScopeStale,
            "{field}"
        );
    }
    let mut empty = source;
    empty["source"]["fallback_index"] = json!(999);
    assert_eq!(
        prepare(&mut ws, empty, "/left/")
            .expect_err("absent row")
            .kind,
        quickthorn_api::ApiErrorKind::NothingChosen
    );
    assert_eq!(
        prepare(&mut ws, json!({"kind":"external","paths":[]}), "/left/")
            .expect_err("empty external")
            .kind,
        quickthorn_api::ApiErrorKind::NothingChosen
    );
    let empty_provider = Arc::new(FakeVfs::builder().dir("/empty").build());
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), empty_provider);
    let mut empty_ws =
        Workspace::new(mounts, path("/empty"), path("/empty")).expect("empty workspace");
    while !empty_ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("empty file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    let mut empty_source = pane_source(&empty_ws, PaneSide::Left);
    empty_source["source"]["fallback_index"] = Value::Null;
    assert_eq!(
        prepare(&mut empty_ws, empty_source, "/empty/")
            .expect_err("no chosen file")
            .kind,
        quickthorn_api::ApiErrorKind::NothingChosen
    );
    assert_eq!(query(None, json!({"PrepareRecordedTransfer":{"operation":"Copy","source":{"kind":"external","paths":[]},"destination":"/left/"}})).expect_err("requires workspace").kind,
        quickthorn_api::ApiErrorKind::NoWorkspace);
    ws.browse_network(PaneSide::Right)
        .expect("open non-file catalogue");
    let tab = ws.column(PaneSide::Right).active().id();
    assert_eq!(prepare(&mut ws, json!({"kind":"pane","source":{"pane":"right","tab":tab,"source_id":0,"generation":0,"fallback_index":null}}), "/left/").expect_err("catalogue has no file source").kind,
        quickthorn_api::ApiErrorKind::NothingChosen);
}

#[test]
fn recorded_capture_only_retained_busy_and_release_ownership_are_enforced() {
    let (mut ws, _) = fixture();
    let source = pane_source(&ws, PaneSide::Right);
    let captured = draft(prepare(&mut ws, source.clone(), "").expect("capture-only drag"));
    let probe = ws.prepare_transfer_validation(captured.capture, "/left/".into());
    assert!(
        !probe.requires_provider_work(),
        "capture-only cannot validate even with supplied text"
    );
    assert_eq!(
        ws.finish_transfer_validation(probe.perform()).refusal,
        Some(quickthorn_api::TransferRefusal::InvalidPath)
    );
    assert_eq!(
        prepare(&mut ws, source.clone(), "/left/")
            .expect_err("owned capture")
            .kind,
        quickthorn_api::ApiErrorKind::TransferCaptureBusy
    );
    assert_eq!(
        prepare(
            &mut ws,
            json!({"kind":"retained","capture":captured.capture + 1}),
            "/left/"
        )
        .expect_err("wrong token")
        .kind,
        quickthorn_api::ApiErrorKind::ContextScopeStale
    );
    ws.release_transfer(captured.capture + 1);
    let obsolete = ws
        .prepare_transfer_validation(captured.capture, "/left/".into())
        .perform();
    let attached = draft(
        prepare(
            &mut ws,
            json!({"kind":"retained","capture":captured.capture}),
            "/left/",
        )
        .expect("attach exactly once"),
    );
    assert_eq!(attached.capture, captured.capture);
    assert_eq!(attached.count, captured.count);
    assert_eq!(attached.total_bytes, captured.total_bytes);
    assert_eq!(attached.origin, captured.origin);
    assert_eq!(
        ws.finish_transfer_validation(obsolete).refusal,
        Some(quickthorn_api::TransferRefusal::StaleCapture)
    );
    assert_eq!(
        prepare(
            &mut ws,
            json!({"kind":"retained","capture":captured.capture}),
            "/left/"
        )
        .expect_err("already attached")
        .kind,
        quickthorn_api::ApiErrorKind::TransferCaptureBusy
    );
    ws.release_transfer(captured.capture);
    let newer = draft(prepare(&mut ws, source.clone(), "/left/").expect("new owner"));
    ws.release_transfer(captured.capture);
    assert_eq!(
        prepare(&mut ws, source, "/left/")
            .expect_err("stale release leaves new owner")
            .kind,
        quickthorn_api::ApiErrorKind::TransferCaptureBusy
    );
    ws.release_transfer(newer.capture);
    ws.select_all().expect("ordinary chosen source");
    let ordinary = ws
        .prepare_transfer(quickthorn_api::TransferOperation::Copy)
        .expect("ordinary capture");
    assert_eq!(
        prepare(
            &mut ws,
            json!({"kind":"retained","capture":ordinary.capture}),
            "/left/"
        )
        .expect_err("Scoped cannot become Recorded")
        .kind,
        quickthorn_api::ApiErrorKind::ContextScopeStale
    );
}

#[test]
fn recorded_handoff_limits_are_typed_and_do_not_limit_ordinary_f5() {
    let (mut ws, _) = fixture();
    let too_many = vec!["ignored"; quickthorn_api::MAX_FILE_HANDOFF_ENTRIES + 1];
    let error = prepare(
        &mut ws,
        json!({"kind":"external","paths":too_many}),
        "/left/",
    )
    .expect_err("entry bound before projection");
    assert_eq!(
        error.kind,
        quickthorn_api::ApiErrorKind::TransferCaptureLimit {
            field: "entries".into(),
            max: quickthorn_api::MAX_FILE_HANDOFF_ENTRIES as u64
        }
    );
    assert!(error.reason.contains("F5/F6"));
    let escaped = "\\".repeat(quickthorn_api::MAX_FILE_HANDOFF_BYTES / 2);
    let error = prepare(
        &mut ws,
        json!({"kind":"external","paths":[escaped]}),
        "/left/",
    )
    .expect_err("escaped encoded byte bound before projection");
    assert_eq!(
        error.kind,
        quickthorn_api::ApiErrorKind::TransferCaptureLimit {
            field: "bytes".into(),
            max: quickthorn_api::MAX_FILE_HANDOFF_BYTES as u64
        }
    );
    let mut builder = FakeVfs::builder().dir("/many").dir("/out");
    for index in 0..=quickthorn_api::MAX_FILE_HANDOFF_ENTRIES {
        builder = builder.file(&format!("/many/item{index}"), 1);
    }
    let provider = Arc::new(builder.build());
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), provider);
    let mut many = Workspace::new(mounts, path("/many"), path("/out")).expect("large workspace");
    while !many
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    many.select_all().expect("all rows");
    let source = pane_source(&many, PaneSide::Left);
    assert!(matches!(
        prepare(&mut many, source, "/out/")
            .expect_err("pane entry bound")
            .kind,
        quickthorn_api::ApiErrorKind::TransferCaptureLimit { .. }
    ));
    assert_eq!(
        many.prepare_transfer(quickthorn_api::TransferOperation::Copy)
            .expect("ordinary capture remains unrestricted")
            .count,
        (quickthorn_api::MAX_FILE_HANDOFF_ENTRIES + 1) as u64
    );
}

struct NativeProjection {
    inner: FakeVfs,
    metadata_calls: AtomicUsize,
    wrong_inverse: bool,
}

impl quickthorn_vfs::VfsProvider for NativeProjection {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(
        &self,
        path: &VPath,
        options: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
        self.inner.list(path, options)
    }
    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
        self.metadata_calls.fetch_add(1, Ordering::Relaxed);
        self.inner.metadata(path)
    }
    fn project_os_path(
        &self,
        path: &VPath,
    ) -> Result<std::path::PathBuf, quickthorn_vfs::VfsError> {
        if self.wrong_inverse {
            return Ok(std::env::temp_dir().join("different-file"));
        }
        #[cfg(windows)]
        {
            let mut segments = path.segments().iter();
            let mut native = std::path::PathBuf::from(format!(
                "{}:\\",
                segments
                    .next()
                    .map(|name| name.display())
                    .unwrap_or_else(|| "C".into())
            ));
            for name in segments {
                native.push(name.as_os_str());
            }
            Ok(native)
        }
        #[cfg(not(windows))]
        {
            Ok(std::path::PathBuf::from(path.display()))
        }
    }
}

fn native_fixture(wrong_inverse: bool) -> (Workspace, Arc<NativeProjection>) {
    let provider = Arc::new(NativeProjection {
        inner: FakeVfs::builder().dir("/listing").build(),
        metadata_calls: AtomicUsize::new(0),
        wrong_inverse,
    });
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), provider.clone());
    let ws = Workspace::new(mounts, path("/listing"), path("/listing")).expect("native workspace");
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
    provider.metadata_calls.store(0, Ordering::Relaxed);
    (ws, provider)
}

#[test]
fn recorded_external_sources_are_exact_deduplicated_unknown_copy_without_metadata() {
    let (mut ws, provider) = native_fixture(false);
    let first = std::env::temp_dir()
        .join("quickthorn-recorded-nonexistent-a")
        .to_str()
        .expect("UTF-8 native fixture")
        .to_owned();
    let second = std::env::temp_dir()
        .join("quickthorn-recorded-nonexistent-b")
        .to_str()
        .expect("UTF-8 native fixture")
        .to_owned();
    let captured = draft(
        prepare(
            &mut ws,
            json!({"kind":"external","paths":[second,first,first]}),
            "/destination/",
        )
        .expect("pure native projection"),
    );
    assert_eq!(captured.count, 2);
    assert_eq!(captured.total_bytes, None);
    assert_eq!(captured.operation, quickthorn_api::TransferOperation::Copy);
    assert_eq!(
        captured.origin,
        quickthorn_api::TransferSourceOrigin::Dropped
    );
    assert_eq!(provider.metadata_calls.load(Ordering::Relaxed), 0);
    ws.release_transfer(captured.capture);
    for invalid in [
        "relative/file",
        "file:///tmp/file",
        "https://host/file",
        "bad\0path",
    ] {
        assert!(matches!(
            prepare(
                &mut ws,
                json!({"kind":"external","paths":[invalid]}),
                "/destination/"
            )
            .expect_err("invalid external path")
            .kind,
            quickthorn_api::ApiErrorKind::TransferSourceInvalid { .. }
        ));
    }
    let (mut inverse, inverse_provider) = native_fixture(true);
    assert!(matches!(
        prepare(
            &mut inverse,
            json!({"kind":"external","paths":[first]}),
            "/destination/"
        )
        .expect_err("inverse mapping refusal")
        .kind,
        quickthorn_api::ApiErrorKind::TransferSourceInvalid { .. }
    ));
    assert_eq!(inverse_provider.metadata_calls.load(Ordering::Relaxed), 0);
    assert_eq!(provider.metadata_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn recorded_native_inputs_refuse_dot_segments_before_projection() {
    let (mut ws, provider) = native_fixture(false);
    for component in [".", ".."] {
        let text = std::env::temp_dir()
            .join(component)
            .join("recorded-file")
            .to_str()
            .expect("UTF-8 fixture")
            .to_owned();
        assert!(matches!(
            prepare(
                &mut ws,
                json!({"kind":"external","paths":[text]}),
                "/destination/"
            )
            .expect_err("dot traversal is forbidden")
            .kind,
            quickthorn_api::ApiErrorKind::TransferSourceInvalid { .. }
        ));
    }
    assert_eq!(provider.metadata_calls.load(Ordering::Relaxed), 0);
}
