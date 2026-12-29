//! Task 4.6: the real mutex-owning desktop bridge stays responsive during resolution.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{Command, Query, QueryResult};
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
fn desktop_pick_native_lookup_releases_actual_workspace_mutex() {
    let root = tempfile::tempdir().expect("test fixture");
    let stores = tempfile::tempdir().expect("test fixture");
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    let gate = Arc::new(Gate {
        state: Mutex::new((false, false)),
        changed: Condvar::new(),
        value: root.path().as_os_str().to_owned(),
    });
    state.with_workspace(|ws, _, _| ws.set_env_lookup(gate.clone()));
    let before = super::ask(&state, Query::Workspace).expect("test fixture");
    let host = state.clone();
    let worker = std::thread::spawn(move || {
        execute(
            &host,
            "folders.resolve",
            json!({"target":{"kind":"template","template":"{env:PICK}"}}),
        )
    });
    let g = gate.state.lock().expect("test fixture");
    let (g, t) = gate
        .changed
        .wait_timeout_while(g, std::time::Duration::from_secs(10), |s| !s.0)
        .expect("test fixture");
    assert!(!t.timed_out());
    drop(g);
    let host = state.clone();
    let native = gate.clone();
    let reader = std::thread::spawn(move || {
        let result = super::ask(&host, Query::Workspace).expect("test fixture");
        let was_blocked = !native.state.lock().expect("test fixture").1;
        (result, was_blocked)
    });
    // Harness watchdog releases a deadlocked implementation; success depends on
    // event ordering, never the elapsed duration.
    let native = gate.clone();
    let watchdog = std::thread::spawn(move || {
        let g = native.state.lock().expect("test fixture");
        let (mut g, _) = native
            .changed
            .wait_timeout_while(g, std::time::Duration::from_secs(3), |s| !s.1)
            .expect("test fixture");
        g.1 = true;
        native.changed.notify_all();
    });
    let (observed, was_blocked) = reader.join().expect("test fixture");
    gate.state.lock().expect("test fixture").1 = true;
    gate.changed.notify_all();
    watchdog.join().expect("test fixture");
    let result = worker.join().expect("test fixture").expect("test fixture");
    assert!(
        was_blocked,
        "query must complete while native lookup is blocked"
    );
    assert_eq!(observed, before);
    let Some(QueryResult::FolderDestination(r)) = result else {
        panic!("destination")
    };
    assert_eq!(
        r.target,
        quickthorn_core::favorite_local_target(
            &quickthorn_vfs::VPath::from_os_path(root.path()).expect("test fixture")
        )
    );
}

#[test]
fn desktop_filesystem_reference_commit_is_off_lock_and_public_cancel_refuses_late_result() {
    let root = tempfile::tempdir().expect("root");
    std::fs::create_dir(root.path().join(".git")).expect("repo");
    std::fs::create_dir(root.path().join("arrival")).expect("candidate");
    let stores = tempfile::tempdir().expect("stores");
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    execute(&state,"hotlist.add",json!({"record":{"id":"","name":"repo","target":{"kind":"template","template":"{env:ROOT}/{newest:*}"},"alias":"repo"}})).expect("add favorite");
    let context = state.with_workspace(|ws, _, _| ws.capture_folder_context(None));
    let id = state.with_workspace(|ws, _, _| {
        ws.hotlist()
            .entries()
            .iter()
            .find(|r| r.alias.as_deref() == Some("repo"))
            .expect("saved alias")
            .id
            .clone()
    });
    let native = Arc::new(quickthorn_testkit::FakeEnvLookup::default());
    native.set("ROOT", Some(root.path().as_os_str().to_owned()));
    state.with_workspace(|ws, _, _| ws.set_env_lookup(native));
    let query:Query=serde_json::from_value(json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"favorite","id":id},"context":context,"intent":"desktop-reference","generation":1,"allow_filesystem":true}}})).expect("query");
    super::ask(&state, query).expect("explicit resolve");
    loop {
        let q: Query = serde_json::from_value(
            json!({"FavoriteTargetResolution":{"intent":"desktop-reference","generation":1}}),
        )
        .expect("status query");
        let r = json!(super::ask(&state, q).expect("status"));
        if r["FavoriteTargetResolution"]["status"] != "pending" {
            assert_eq!(
                r["FavoriteTargetResolution"]["outcome"]["kind"], "resolved",
                "{r}"
            );
            break;
        }
        std::thread::yield_now();
    }
    let reference = json!({"intent":"desktop-reference","generation":1});
    let preview = json!(execute(
        &state,
        "folders.resolve",
        json!({"path":"@repo/","dynamic_resolution":reference})
    )
    .expect("compose")
    .expect("destination"));
    let alias = &preview["FolderDestination"]["alias"];
    let fence = json!({"text":alias["text"],"target":alias["target"],"store_revision":alias["store_revision"],"bare":alias["bare"],"directory_intent":alias["directory_intent"],"dynamic_resolution":reference});
    let gate = Arc::new(Gate {
        state: Mutex::new((false, false)),
        changed: Condvar::new(),
        value: root.path().as_os_str().to_owned(),
    });
    state.with_workspace(|ws, _, _| ws.set_env_lookup(gate.clone()));
    let before = super::ask(&state, Query::Workspace).expect("before");
    let host = state.clone();
    let worker = std::thread::spawn(move || {
        execute(
            &host,
            "folders.open",
            json!({"intent":"desktop-fs-commit","context":context,"destination":{"path":"@repo/"},"alias_expectation":fence}),
        )
    });
    let g = gate.state.lock().expect("lock");
    let (g, t) = gate
        .changed
        .wait_timeout_while(g, std::time::Duration::from_secs(10), |s| !s.0)
        .expect("wait");
    assert!(!t.timed_out());
    drop(g);
    let native = gate.clone();
    let host = state.clone();
    let reader = std::thread::spawn(move || {
        let r = super::ask(&host, Query::Workspace).expect("responsive query");
        execute(
            &host,
            "folders.cancel",
            json!({"intent":"desktop-fs-commit"}),
        )
        .expect("responsive cancel");
        (r, !native.state.lock().expect("lock").1)
    });
    let native = gate.clone();
    let watchdog = std::thread::spawn(move || {
        let g = native.state.lock().expect("lock");
        let (mut g, _) = native
            .changed
            .wait_timeout_while(g, std::time::Duration::from_secs(3), |s| !s.1)
            .expect("watchdog");
        g.1 = true;
        native.changed.notify_all();
    });
    let (observed, blocked) = reader.join().expect("reader");
    gate.state.lock().expect("lock").1 = true;
    gate.changed.notify_all();
    watchdog.join().expect("watchdog");
    let error = worker
        .join()
        .expect("worker")
        .expect_err("cancelled handoff");
    assert_eq!(
        json!(error)["kind"]["DynamicTarget"]["error"]["kind"],
        "cancelled"
    );
    assert!(
        blocked,
        "query and cancel complete while native work remains blocked"
    );
    assert_eq!(observed, before);
    assert_eq!(super::ask(&state, Query::Workspace).expect("after"), before);
}
