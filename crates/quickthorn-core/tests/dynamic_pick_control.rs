//! Task 7.1: the shipping transfer/Find prepared owner remains observable off-lock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use quickthorn_api::*;
use quickthorn_core::{FavoriteStore, Workspace};
use quickthorn_testkit::{FakeLocalCalendar, FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use std::{sync::Arc, time::Duration};

fn path(suffix: &str) -> VPath {
    VPath::from_os_path(std::path::Path::new(&format!(
        "{}{suffix}",
        if cfg!(windows) {
            "C:/pick-control/"
        } else {
            "/pick-control/"
        }
    )))
    .unwrap()
}
struct Fixture {
    ws: Workspace,
    vfs: Arc<FakeVfs>,
    reference: Box<DynamicResolutionRef>,
    expectation: AliasPathExpectation,
    _store: tempfile::TempDir,
}
fn fixture() -> Fixture {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(&path("source").display())
            .dir(&path("source/docs").display())
            .file(&path("source/.git").display(), 1)
            .file(&path("source/chosen").display(), 1)
            .build()
            .with_kind(ProviderKind::Local),
    );
    for op in [OpKind::Metadata, OpKind::List] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new_with_clock(
        mounts,
        path("source"),
        path("source"),
        Arc::new(vfs.clock()),
    )
    .unwrap();
    for side in [PaneSide::Left, PaneSide::Right] {
        while !ws
            .column(side)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    ws.select_by_pattern("chosen").unwrap();
    ws.set_local_calendar(Arc::new(FakeLocalCalendar::new(
        quickthorn_core::LocalDate::new(2026, 11, 6),
    )));
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut record = FavoriteRecord::folder(
        "owner",
        "Owner",
        FavoriteTarget::Template {
            template: "{repo}/docs".into(),
        },
    );
    record.alias = Some("owner".into());
    store
        .mutate(None, FavoriteMutation::Add { record })
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let context = ws.capture_folder_context(None);
    let args = DynamicResolveArgs {
        source: DynamicResolveSource::Favorite {
            id: "owner".into(),
            side: None,
        },
        context: context.clone(),
        intent: "control-reference".into(),
        generation: 1,
        allow_filesystem: true,
        native_variables: NativeVariablePolicy::Literal,
        current_folder: None,
    };
    ws.begin_dynamic_resolution(args).unwrap();
    loop {
        let result = ws
            .dynamic_resolution_status("control-reference", 1)
            .unwrap();
        if result.status != DynamicResolutionStatus::Pending {
            assert!(matches!(
                result.outcome,
                Some(DynamicResolutionOutcome::Resolved { .. })
            ));
            break;
        }
        std::thread::yield_now();
    }
    let reference = Box::new(DynamicResolutionRef {
        intent: "control-reference".into(),
        generation: 1,
    });
    let resolved = ws
        .resolve_folder_destination(FolderResolveArgs {
            project: None,
            dynamic_resolution: Some(reference.clone()),
            favorite_id: None,
            target: None,
            path: Some("@owner/".into()),
            source: FolderSearchSource::Favorites,
            context: Some(context),
            side: None,
        })
        .unwrap();
    let alias = resolved.alias.unwrap();
    let expectation = AliasPathExpectation {
        dynamic_resolution: alias.dynamic_resolution,
        text: alias.text,
        store_revision: alias.store_revision,
        target: alias.target,
        directory_intent: alias.directory_intent,
        bare: alias.bare,
    };
    Fixture {
        ws,
        vfs,
        reference,
        expectation,
        _store: dir,
    }
}
fn find_command(expectation: &AliasPathExpectation) -> Command {
    Command::Execute {
        binding_chord: None,
        id: "find.start".into(),
        args: serde_json::json!({"root":"@owner/","name":"*","alias_expectations":[{"root_index":0,"expectation":expectation}]}),
    }
}

#[test]
fn dynamic_pick_control_transfer_cancel_retains_physical_slot_and_refuses_late_handoff() {
    let mut f = fixture();
    let draft = f.ws.prepare_transfer(TransferOperation::Copy).unwrap();
    let prepared =
        f.ws.prepare_transfer_picks(
            draft.capture,
            &[("@owner/".into(), Some(f.reference.clone()))],
        )
        .unwrap()
        .unwrap();
    let control = prepared.control();
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    f.vfs.schedule(rule.on_path(&path("source/.git")));
    let worker = std::thread::spawn(move || prepared.perform());
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    let before = f
        .vfs
        .fault_reports()
        .iter()
        .map(|r| r.calls_seen)
        .collect::<Vec<_>>();
    let policy = quickthorn_core::ListingBudgets::default().local;
    assert_eq!(control.progress(), DynamicResolutionProgress::Normal);
    f.vfs.clock().advance(policy.slow_after);
    assert_eq!(control.progress(), DynamicResolutionProgress::Slow);
    f.vfs.clock().advance(policy.stall_after);
    assert_eq!(control.progress(), DynamicResolutionProgress::Stalled);
    assert_eq!(
        f.vfs
            .fault_reports()
            .iter()
            .map(|r| r.calls_seen)
            .collect::<Vec<_>>(),
        before
    );
    control.cancel();
    let mut held = Vec::new();
    for _ in 0..7 {
        held.push(
            f.ws.prepare_pick_command(&find_command(&f.expectation))
                .unwrap()
                .unwrap(),
        );
    }
    let refused = f.ws.prepare_pick_command(&find_command(&f.expectation));
    assert!(matches!(
        refused,
        Err(quickthorn_core::CoreError::Favorite(
            quickthorn_core::FavoriteError::Busy
        ))
    ));
    drop(held);
    gate.release();
    let outcome = worker.join().unwrap();
    let mut called = false;
    let error =
        f.ws.finish_pick(Some(outcome), |_| {
            called = true;
        })
        .unwrap_err();
    assert!(!called);
    assert!(
        matches!(ApiError::from(error).kind, ApiErrorKind::DynamicTarget { error } if matches!(*error, DynamicTargetError::Cancelled))
    );
    assert!(f.ws.find_session().is_none());
    let successor =
        f.ws.prepare_pick_command(&find_command(&f.expectation))
            .unwrap()
            .unwrap();
    let successor_control = successor.control();
    control.cancel();
    drop(control);
    let outcome = successor.perform();
    assert_eq!(
        successor_control.progress(),
        DynamicResolutionProgress::Normal
    );
    assert!(f.ws.finish_pick(Some(outcome), |_| true).unwrap());
}

#[test]
fn dynamic_pick_control_find_cancel_refuses_domain_action_after_worker_returns() {
    let mut f = fixture();
    let command = find_command(&f.expectation);
    let prepared = f.ws.prepare_pick_command(&command).unwrap().unwrap();
    let control = prepared.control();
    let outcome = prepared.perform();
    control.cancel();
    let registry = quickthorn_core::build_registry().unwrap();
    let error =
        f.ws.finish_pick(Some(outcome), |ws| {
            quickthorn_core::handle_command(ws, &registry, command)
        })
        .unwrap_err();
    assert!(
        matches!(ApiError::from(error).kind, ApiErrorKind::DynamicTarget { error } if matches!(*error, DynamicTargetError::Cancelled))
    );
    assert!(f.ws.find_session().is_none());
}
