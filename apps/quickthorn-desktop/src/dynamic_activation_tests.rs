//! Task 4.5: the real mutex-owning desktop bridge stays responsive during resolution.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{ApiErrorKind, Command, Query, QueryResult};
use serde_json::{json, Value};
use std::sync::{Arc, Condvar, Mutex};

struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
    value: std::ffi::OsString,
}
impl quickthorn_core::EnvLookup for Gate {
    fn var_os(&self, _: &str) -> Option<std::ffi::OsString> {
        let mut s = self.state.lock().expect("lock");
        s.0 = true;
        self.changed.notify_all();
        while !s.1 {
            s = self.changed.wait(s).expect("wait");
        }
        Some(self.value.clone())
    }
}
fn execute(
    state: &crate::ShellState,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    super::dispatch(
        state,
        Command::Execute {
            id: id.into(),
            args,
            binding_chord: None,
        },
    )
}
#[test]
fn desktop_dynamic_pair_resolves_off_lock_and_cancel_has_no_pane_effects() {
    let root = tempfile::tempdir().expect("root");
    let stores = tempfile::tempdir().expect("stores");
    let destination = root.path().join("arrival");
    std::fs::create_dir(&destination).expect("directory");
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    let target = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&destination).expect("path"),
    );
    let revision = state.with_workspace(|ws, _, _| ws.hotlist().revision());
    let answer=execute(&state,"hotlist.add",json!({"expected_revision":revision,"record":{"id":"","name":"Dynamic pair","kind":"pair","left":{"kind":"template","template":"{env:BRIDGE_ROOT}"},"right":target}})).expect("add");
    let Some(QueryResult::FavoriteMutation(result)) = answer else {
        panic!("mutation result")
    };
    let id = result.record_id.expect("id");
    let gate = Arc::new(Gate {
        state: Mutex::new((false, false)),
        changed: Condvar::new(),
        value: destination.into_os_string(),
    });
    state.with_workspace(|ws, _, _| ws.set_env_lookup(gate.clone()));
    let before = super::ask(&state, Query::Workspace).expect("workspace");
    let host = state.clone();
    let worker = std::thread::spawn(move || {
        execute(
            &host,
            "hotlist.go",
            json!({"id":id,"intent":"desktop-blocked"}),
        )
    });
    let g = gate.state.lock().expect("lock");
    let (g, t) = gate
        .changed
        .wait_timeout_while(g, std::time::Duration::from_secs(10), |s| !s.0)
        .expect("wait");
    assert!(!t.timed_out() && g.0);
    drop(g);
    assert_eq!(
        super::ask(&state, Query::Workspace).expect("workspace query while blocked"),
        before
    );
    execute(
        &state,
        "folders.cancel",
        json!({"intent":"desktop-blocked"}),
    )
    .expect("cancel while blocked");
    gate.state.lock().expect("lock").1 = true;
    gate.changed.notify_all();
    let e = worker.join().expect("thread").expect_err("cancelled");
    assert!(matches!(e.kind, ApiErrorKind::DynamicTarget { .. }));
    assert_eq!(super::ask(&state, Query::Workspace).expect("after"), before);
}

#[test]
fn desktop_group4_r2_blocked_group_has_exact_progress_cancel_and_physical_admission() {
    use quickthorn_api::{
        FavoriteMutation, FavoritePlace, FavoritePlaceTarget, FavoriteRecord, PaneSide,
    };
    use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
    use quickthorn_vfs::{MountTable, ProviderKind, VPath};
    use std::time::Duration;
    struct Release(HangGate);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let root = tempfile::tempdir().expect("root");
    let stores = tempfile::tempdir().expect("stores");
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    let native = if cfg!(windows) {
        "C:/desktop-group"
    } else {
        "/desktop-group"
    };
    let source =
        VPath::from_os_path(std::path::Path::new(&format!("{native}/source"))).expect("source");
    let other =
        VPath::from_os_path(std::path::Path::new(&format!("{native}/other"))).expect("other");
    let marker = VPath::from_os_path(std::path::Path::new(&format!("{native}/source/.git")))
        .expect("marker");
    let fake = Arc::new(
        FakeVfs::builder()
            .dir(&source.display())
            .dir(&other.display())
            .file(&marker.display(), 0)
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), fake.clone());
    let mut ws =
        quickthorn_core::Workspace::new_with_clock(mounts, source, other, Arc::new(fake.clock()))
            .expect("workspace");
    let store = quickthorn_core::FavoriteStore::at(stores.path().join("group.toml"));
    ws.attach_hotlist_store(store.clone()).expect("store");
    store
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: String::new(),
                    name: "blocked group".into(),
                },
            },
        )
        .expect("group");
    let group = store.load().expect("load").groups()[0].id.clone();
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    id: String::new(),
                    name: "repo".into(),
                    place: FavoritePlace::Folder(FavoritePlaceTarget {
                        target: serde_json::from_value(
                            json!({"kind":"template","template":"{repo}"}),
                        )
                        .expect("target"),
                        view: None,
                    }),
                    group_id: Some(group.clone()),
                    alias: None,
                    quick_key: None,
                },
            },
        )
        .expect("record");
    state.with_workspace(|existing, _, _| *existing = ws);
    execute(&state, "hotlist.refresh", Value::Null).expect("refresh");
    for pane in [PaneSide::Left, PaneSide::Right] {
        state.with_workspace(|ws, _, _| {
            while !ws
                .column(pane)
                .active()
                .file()
                .expect("file")
                .session()
                .is_complete()
            {
                std::thread::yield_now();
            }
        });
    }
    let before = state.with_workspace(|ws, _, _| ws.session_snapshot());
    let workspace = super::ask(&state, Query::Workspace).expect("workspace");
    let recents = state.with_workspace(|ws, _, _| {
        ws.folder_search(quickthorn_api::FolderSearchArgs {
            source: quickthorn_api::FolderSearchSource::Recent,
            ..Default::default()
        })
        .expect("recents")
    });
    let (fault, gate) = FaultRule::hang(OpKind::Metadata);
    fake.schedule(fault.on_path(&marker));
    let _release = Release(gate.clone());
    let mut workers = Vec::new();
    for n in 0..8 {
        let host = state.clone();
        let group = group.clone();
        workers.push(std::thread::spawn(move || {
            execute(
                &host,
                "hotlist.open_group",
                json!({"group_id":group,"intent":format!("desktop-group-{n}"),"generation":1}),
            )
        }));
        assert!(
            gate.wait_until_waiting(n + 1, Duration::from_secs(5)),
            "group must enter real provider work"
        );
    }
    let status = |intent: &str| {
        let q = serde_json::from_value(json!({"GroupOpenStatus":{"intent":intent,"generation":1}}))
            .expect("query");
        json!(super::ask(&state, q).expect("status"))["GroupOpenStatus"].clone()
    };
    let calls_before = fake.fault_reports();
    for (advance, expected) in [
        (Duration::ZERO, "normal"),
        (Duration::from_millis(500), "slow"),
        (Duration::from_secs(100), "stalled"),
    ] {
        fake.clock().advance(advance);
        let r = status("desktop-group-0");
        assert_eq!(r["status"], "pending");
        assert_eq!(r["progress"], expected);
        assert!(r.get("result").is_none() && r.get("error").is_none());
        assert_eq!(
            super::ask(&state, Query::Workspace).expect("responsive query"),
            workspace
        );
        assert_eq!(gate.waiting(), workers.len());
    }
    assert_eq!(
        fake.fault_reports(),
        calls_before,
        "observation reads perform no provider work"
    );
    let context = state.with_workspace(|ws, _, _| ws.capture_folder_context(None));
    let explicit: Query = serde_json::from_value(json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"draft","target":{"kind":"template","template":"{repo}"}},"context":context,"intent":"explicit-ninth","generation":1,"allow_filesystem":true}}})).expect("explicit query");
    assert!(matches!(
        super::ask(&state, explicit)
            .expect_err("same physical pool")
            .kind,
        ApiErrorKind::FavoriteBusy
    ));
    for n in 0..workers.len() {
        let intent = format!("desktop-group-{n}");
        execute(&state, "folders.cancel", json!({"intent":intent})).expect("cancel blocked work");
        let r = status(&intent);
        assert_eq!(r["status"], "cancelled");
        assert_eq!(
            r["error"]["kind"]["DynamicTarget"]["error"]["kind"],
            "cancelled"
        );
    }
    let error = execute(
        &state,
        "hotlist.open_group",
        json!({"group_id":group,"intent":"ninth-group","generation":1}),
    )
    .expect_err("cancel cannot release eight physical permits");
    assert!(matches!(error.kind, ApiErrorKind::FavoriteBusy));
    assert_eq!(gate.waiting(), workers.len());
    gate.release();
    for worker in workers {
        assert!(matches!(
            worker
                .join()
                .expect("join")
                .expect_err("late cancelled")
                .kind,
            ApiErrorKind::DynamicTarget { .. }
        ));
    }
    assert_eq!(
        state.with_workspace(|ws, _, _| ws.session_snapshot()),
        before
    );
    assert_eq!(
        super::ask(&state, Query::Workspace).expect("after"),
        workspace
    );
    assert_eq!(
        state.with_workspace(|ws, _, _| ws
            .folder_search(quickthorn_api::FolderSearchArgs {
                source: quickthorn_api::FolderSearchSource::Recent,
                ..Default::default()
            })
            .expect("recents")),
        recents
    );
    execute(&state, "hotlist.undo_open", Value::Null).expect_err("no cancelled receipt");
    assert_eq!(status("desktop-group-0")["status"], "cancelled");
    let accepted = execute(
        &state,
        "hotlist.open_group",
        json!({"group_id":group,"intent":"desktop-group-0","generation":2}),
    )
    .expect("permits actually reclaimed after return");
    assert!(matches!(accepted, Some(QueryResult::GroupOpen(_))));
    assert_eq!(
        state.with_workspace(|ws, _, _| ws.column(PaneSide::Left).tabs().len()),
        1,
        "repository equals existing source tab"
    );
}
