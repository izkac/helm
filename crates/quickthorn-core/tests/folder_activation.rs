//! Captured folder intent, off-lock validation and side-effect-free resolution.
#![allow(clippy::expect_used)]
use quickthorn_api::{
    FolderCompletionArgs, FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderWorkStatus,
    PaneSide,
};
use quickthorn_core::{favorite_local_target, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}
fn fixture() -> (Workspace, Arc<FakeVfs>) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .file_with_content("/source/mark", b"x")
            .dir("/other")
            .dir("/destination")
            .file_with_content("/destination/exact", b"yes")
            .dir("/design")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("/source"), path("/other")).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = ws.column(side).active().file().expect("file").session();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    ws.cursor_first().expect("cursor");
    ws.toggle_selection().expect("mark");
    (ws, vfs)
}
fn args(ws: &Workspace, intent: &str, mode: FolderOpenMode, value: &str) -> FolderOpenArgs {
    FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: Some(favorite_local_target(&path(value))),
            path: None,
            source: Default::default(),
            context: None,
            side: None,
        },
        context: ws.capture_folder_context(Some(PaneSide::Left)),
        mode,
        existing_tab: None,
        intent: intent.into(),
    }
}
fn settle(ws: &mut Workspace, intent: &str) -> quickthorn_api::FolderOpenResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = ws.folder_open_result(intent).expect("result");
        if result.status != FolderWorkStatus::Pending {
            return result;
        }
        assert!(Instant::now() < deadline, "open never completed");
        std::thread::yield_now();
    }
}

#[test]
fn every_mode_opens_the_exact_destination_and_other_modes_preserve_source() {
    for mode in [
        FolderOpenMode::Current,
        FolderOpenMode::NewTab,
        FolderOpenMode::Other,
        FolderOpenMode::OtherNewTab,
    ] {
        let (mut ws, _) = fixture();
        let source = ws.column(PaneSide::Left).active().id();
        let marks = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .selection()
            .len();
        ws.begin_folder_open(args(&ws, "open", mode, "/destination"))
            .expect("begin");
        let result = settle(&mut ws, "open");
        assert_eq!(result.status, FolderWorkStatus::Opened);
        let side = if matches!(mode, FolderOpenMode::Other | FolderOpenMode::OtherNewTab) {
            PaneSide::Right
        } else {
            PaneSide::Left
        };
        assert_eq!(
            ws.column(side).active().file().expect("target").path(),
            &path("/destination")
        );
        assert_eq!(ws.active_side(), PaneSide::Left);
        if side == PaneSide::Right || mode == FolderOpenMode::NewTab {
            let tab = ws
                .column(PaneSide::Left)
                .tabs()
                .iter()
                .find(|tab| tab.id() == source)
                .expect("source remains");
            assert_eq!(tab.file().expect("source").path(), &path("/source"));
            assert_eq!(tab.file().expect("source").selection().len(), marks);
        }
        assert_eq!(
            ws.column(side).tabs().len(),
            if matches!(mode, FolderOpenMode::NewTab | FolderOpenMode::OtherNewTab) {
                2
            } else {
                1
            }
        );
    }
}

#[test]
fn same_folder_and_failed_new_tab_preserve_marks_cursor_history_and_tab_count() {
    let (mut ws, _) = fixture();
    let before = ws.session_snapshot();
    ws.begin_folder_open(args(&ws, "same", FolderOpenMode::Current, "/source"))
        .expect("same");
    assert_eq!(settle(&mut ws, "same").status, FolderWorkStatus::Unchanged);
    assert_eq!(ws.session_snapshot(), before);
    ws.begin_folder_open(args(&ws, "missing", FolderOpenMode::NewTab, "/missing"))
        .expect("accepted");
    assert_eq!(settle(&mut ws, "missing").status, FolderWorkStatus::Failed);
    assert_eq!(ws.session_snapshot(), before);
}

#[test]
fn pick_only_relative_path_uses_captured_source_without_io_or_any_state_change() {
    let (mut ws, vfs) = fixture();
    let context = ws.capture_folder_context(Some(PaneSide::Left));
    ws.set_active_side(PaneSide::Right);
    let before = ws.session_snapshot();
    vfs.schedule(FaultRule::delay(OpKind::List, Duration::ZERO));
    vfs.schedule(FaultRule::delay(OpKind::Metadata, Duration::ZERO));
    let before_calls = vfs.fault_reports();
    let resolved = ws
        .resolve_folder_destination(FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            path: Some("../design".into()),
            source: Default::default(),
            context: Some(context),
            side: None,
        })
        .expect("relative");
    assert_eq!(resolved.target, favorite_local_target(&path("/design")));
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(vfs.fault_reports(), before_calls);
    assert_eq!(
        ws.folder_search(Default::default()).expect("recent").total,
        0
    );
    for value in [
        "ordinary words",
        "https://example.com",
        "sftp://user:secret@host/folder",
    ] {
        assert!(ws
            .resolve_folder_destination(FolderResolveArgs {
                project: None,
                dynamic_resolution: None,
                favorite_id: None,
                target: None,
                path: Some(value.into()),
                source: Default::default(),
                context: None,
                side: None,
            })
            .is_err());
    }
}

#[test]
fn slow_validation_is_off_lock_and_late_cancelled_stale_and_repeated_intents_cannot_land() {
    let (mut ws, vfs) = fixture();
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(rule.on_path(&path("/destination")));
    let open = args(&ws, "one", FolderOpenMode::NewTab, "/destination");
    ws.begin_folder_open(open.clone()).expect("begin");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    ws.begin_folder_open(open).expect("repeat coalesces");
    ws.navigate(PaneSide::Left, path("/design"))
        .expect("new user route");
    gate.release();
    assert_eq!(settle(&mut ws, "one").status, FolderWorkStatus::Stale);
    assert_eq!(ws.column(PaneSide::Left).tabs().len(), 1);
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("/design")
    );
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(rule.on_path(&path("/source")));
    ws.begin_folder_open(args(&ws, "cancel", FolderOpenMode::OtherNewTab, "/source"))
        .expect("begin");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    ws.cancel_folder_work("cancel").expect("cancel");
    assert_eq!(
        settle(&mut ws, "cancel").status,
        FolderWorkStatus::Cancelled
    );
    gate.release();
    ws.poll_folder_work();
    assert_eq!(ws.column(PaneSide::Right).tabs().len(), 1);
}

#[test]
fn blocked_completion_does_not_block_dispatched_copy_cached_search_or_other_pane_listing() {
    use quickthorn_api::JobState;
    use quickthorn_vfs::VfsProvider;

    let (mut ws, vfs) = fixture();
    let engine = Arc::new(quickthorn_ops::Engine::new(
        ws.vfs_provider(),
        ws.job_event_sink(),
    ));
    ws.attach_engine(engine.clone());
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&path("/destination")));
    ws.begin_folder_completion(FolderCompletionArgs {
        dynamic_resolution: None,
        intent: "blocked-parent".into(),
        generation: 1,
        text: "/destination/".into(),
        context: ws.capture_folder_context(None),
        len: 50,
    })
    .expect("completion admitted");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));

    let page = ws.folder_search(Default::default()).expect("cached search");
    assert!(page.rows.len() <= 50);
    ws.cursor_down()
        .expect("the source file, not the parent entry");
    ws.toggle_selection().expect("mark the source file");
    quickthorn_core::build_registry()
        .expect("registry")
        .dispatch(&mut ws, "file.copy", serde_json::Value::Null)
        .expect("copy dispatch remains available");
    let job = engine.jobs().first().expect("one copy job").id;
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.job(job).expect("copy job").state != JobState::Completed {
        assert!(Instant::now() < deadline, "copy blocked behind completion");
        std::thread::yield_now();
    }
    assert_eq!(
        vfs.read(&path("/other/mark"))
            .expect("copied file")
            .read_to_end()
            .expect("copied bytes"),
        b"x"
    );
    ws.navigate(PaneSide::Right, path("/design"))
        .expect("other pane navigation remains available");
    let listing = ws.column(PaneSide::Right).active().file().expect("file");
    while !listing.session().is_complete() {
        assert!(
            Instant::now() < deadline,
            "listing blocked behind completion"
        );
        std::thread::yield_now();
    }
    assert_eq!(listing.path(), &path("/design"));
    assert_eq!(
        ws.folder_completion_window("blocked-parent", 1)
            .expect("still pending")
            .status,
        FolderWorkStatus::Pending
    );
    ws.cancel_folder_work("blocked-parent").expect("cancel");
    gate.release();
}

#[test]
fn completion_is_bounded_reports_incomplete_and_old_generation_cannot_replace_new() {
    let mut builder = FakeVfs::builder().dir("/source").dir("/other");
    for n in 0..6000 {
        builder = builder.dir(&format!("/source/folder{n:04}"));
    }
    let vfs = Arc::new(
        builder
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("/source"), path("/other")).expect("workspace");
    let context = ws.capture_folder_context(None);
    let request = FolderCompletionArgs {
        dynamic_resolution: None,
        intent: "completion".into(),
        generation: 1,
        text: "/source/".into(),
        context,
        len: 50,
    };
    ws.begin_folder_completion(request.clone()).expect("begin");
    let mut next = request;
    next.generation = 2;
    next.text = "/other/".into();
    ws.begin_folder_completion(next).expect("supersede");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let page = ws.folder_completion_window("completion", 2).expect("page");
        if page.status == FolderWorkStatus::Complete {
            assert!(page.rows.is_empty());
            assert_eq!(page.text, "/other/");
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(ws.folder_completion_window("completion", 1).is_err());
    ws.begin_folder_completion(FolderCompletionArgs {
        dynamic_resolution: None,
        intent: "huge".into(),
        generation: 1,
        text: "/source/".into(),
        context: ws.capture_folder_context(None),
        len: 200,
    })
    .expect("huge");
    loop {
        let page = ws.folder_completion_window("huge", 1).expect("page");
        if page.status == FolderWorkStatus::Complete {
            assert!(page.incomplete);
            assert!(page.rows.len() <= 200);
            assert!(page.scanned <= 4096);
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn cancelled_workers_retain_all_eight_permits_until_provider_io_really_finishes() {
    use quickthorn_vfs::VfsProvider;
    let (mut ws, vfs) = fixture();
    let before = ws.session_snapshot();
    let mut gates = Vec::new();
    for index in 0..8 {
        let destination = format!("/destination/held-{index}");
        vfs.mkdir(&path(&destination)).expect("destination");
        let (rule, gate) = FaultRule::hang(OpKind::Metadata);
        vfs.schedule(rule.on_path(&path(&destination)));
        let intent = format!("held-{index}");
        ws.begin_folder_open(args(&ws, &intent, FolderOpenMode::NewTab, &destination))
            .expect("admit");
        assert!(gate.wait_until_entered(Duration::from_secs(5)));
        ws.cancel_folder_work(&intent).expect("cancel subscriber");
        assert_eq!(settle(&mut ws, &intent).status, FolderWorkStatus::Cancelled);
        gates.push(gate);
    }
    assert!(matches!(
        ws.begin_folder_open(args(&ws, "ninth", FolderOpenMode::NewTab, "/design")),
        Err(quickthorn_core::CoreError::Favorite(
            quickthorn_core::FavoriteError::Busy
        ))
    ));
    assert_eq!(ws.session_snapshot(), before);
    for gate in gates {
        gate.release();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        ws.poll_folder_work();
        match ws.begin_folder_open(args(
            &ws,
            "after-workers",
            FolderOpenMode::NewTab,
            "/design",
        )) {
            Ok(_) => break,
            Err(quickthorn_core::CoreError::Favorite(quickthorn_core::FavoriteError::Busy)) => {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            other => panic!("unexpected admission: {other:?}"),
        }
    }
    assert_eq!(
        settle(&mut ws, "after-workers").status,
        FolderWorkStatus::Opened
    );
    assert_eq!(
        ws.column(PaneSide::Left).tabs().len(),
        2,
        "none of the cancelled tabs landed"
    );
}

#[test]
fn repeated_different_intent_coalesces_and_closed_or_navigated_destinations_refuse() {
    let (mut ws, vfs) = fixture();
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(rule.on_path(&path("/destination")));
    let request = args(&ws, "original", FolderOpenMode::OtherNewTab, "/destination");
    let first = ws.begin_folder_open(request.clone()).expect("admit");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    let mut repeat = request;
    repeat.intent = "different-ui-event".into();
    assert_eq!(ws.begin_folder_open(repeat).expect("coalesces"), first);
    let captured = ws.column(PaneSide::Right).active().id();
    ws.new_tab(PaneSide::Right).expect("replacement");
    ws.close_tab_by_id(captured).expect("captured tab closes");
    let after_close = ws.session_snapshot();
    gate.release();
    assert_eq!(settle(&mut ws, "original").status, FolderWorkStatus::Stale);
    assert_eq!(ws.session_snapshot(), after_close);
    let context = ws.capture_folder_context(Some(PaneSide::Left));
    let existing = quickthorn_api::FolderExistingTab {
        pane: PaneSide::Right,
        tab: context.other.tab,
        route_generation: context.other.route_generation,
    };
    ws.navigate(PaneSide::Right, path("/design"))
        .expect("existing tab changes folder");
    let before = ws.session_snapshot();
    let mut request = args(&ws, "exact-switch", FolderOpenMode::SwitchTab, "/other");
    request.existing_tab = Some(existing);
    assert!(matches!(
        ws.begin_folder_open(request),
        Err(quickthorn_core::CoreError::FolderTargetStale)
    ));
    assert_eq!(ws.session_snapshot(), before);
}

#[test]
fn virtual_route_can_open_a_real_favorite_but_cannot_be_added_as_a_folder() {
    let (mut ws, _) = fixture();
    ws.navigate_route(
        PaneSide::Left,
        quickthorn_api::PaneRoute::Network {
            view: quickthorn_api::NetworkRouteView::SavedConnected,
            filter: String::new(),
            cursor: None,
        },
    )
    .expect("virtual route");
    let capture = ws.capture_folder_pane(PaneSide::Left);
    assert!(ws.folder_favorite_draft(capture).is_err());
    ws.begin_folder_open(args(
        &ws,
        "from-virtual",
        FolderOpenMode::Current,
        "/destination",
    ))
    .expect("admit");
    assert_eq!(
        settle(&mut ws, "from-virtual").status,
        FolderWorkStatus::Opened
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("/destination")
    );
}

#[test]
fn explicit_paths_refuse_root_escape_and_smb_ports_including_bracketed_ipv6() {
    let (ws, _) = fixture();
    for value in [
        "smb://[::1]:445/Team",
        "smb://nas:445/Team",
        "/../../outside",
    ] {
        assert!(
            matches!(
                ws.resolve_folder_destination(FolderResolveArgs {
                    project: None,
                    dynamic_resolution: None,
                    favorite_id: None,
                    target: None,
                    source: Default::default(),
                    path: Some(value.into()),
                    context: Some(ws.capture_folder_context(None)),
                    side: None,
                }),
                Err(quickthorn_core::CoreError::Favorite(
                    quickthorn_core::FavoriteError::Validation { .. }
                ))
            ),
            "{value}"
        );
    }
    #[cfg(windows)]
    assert!(ws
        .resolve_folder_destination(FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            source: Default::default(),
            path: Some("C:\\..\\outside".into()),
            context: None,
            side: None,
        })
        .is_err());
}
