//! Task 4.7: actual desktop dispatch releases the host mutex for confirmation.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{Command, DynamicTargetError, FolderWorkStatus, Query, QueryResult};
use serde_json::{json, Value};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct Native {
    state: Mutex<(bool, bool, bool)>,
    changed: Condvar,
    value: std::ffi::OsString,
}
impl quickthorn_core::EnvLookup for Native {
    fn var_os(&self, _: &str) -> Option<std::ffi::OsString> {
        let mut s = self.state.lock().expect("native gate");
        if s.0 {
            s.1 = true;
            self.changed.notify_all();
            while !s.2 {
                s = self.changed.wait(s).expect("release");
            }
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
struct Fx {
    state: Arc<crate::ShellState>,
    native: Arc<Native>,
    args: Value,
    root: tempfile::TempDir,
    _stores: tempfile::TempDir,
}
fn fixture() -> Fx {
    let root = tempfile::tempdir().expect("root");
    let stores = tempfile::tempdir().expect("stores");
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    let native = Arc::new(Native {
        state: Mutex::new((false, false, false)),
        changed: Condvar::new(),
        value: root.path().as_os_str().to_owned(),
    });
    state.with_workspace(|ws, _, _| ws.set_env_lookup(native.clone()));
    let answer=execute(&state,"hotlist.add",json!({"record":{"id":"","name":"Missing desktop","target":{"kind":"template","template":"{env:BRIDGE}/2026/11"}}})).expect("add");
    let Some(QueryResult::FavoriteMutation(r)) = answer else {
        panic!("mutation")
    };
    let id = r.record_id.expect("id");
    let context = state.with_workspace(|ws, _, _| ws.capture_folder_context(None));
    execute(
        &state,
        "hotlist.go",
        json!({"id":id,"context":context,"intent":"desktop-missing"}),
    )
    .expect("accept");
    let until = Instant::now() + Duration::from_secs(15);
    let plan = loop {
        let QueryResult::FolderOpen(r) = super::ask(
            &state,
            Query::FolderOpen {
                intent: "desktop-missing".into(),
            },
        )
        .expect("status") else {
            panic!("folder status")
        };
        if r.status != FolderWorkStatus::Pending {
            assert_eq!(r.status, FolderWorkStatus::MissingFolder);
            let quickthorn_api::ApiErrorKind::DynamicTarget { error } =
                r.error.expect("missing").kind
            else {
                panic!("dynamic error")
            };
            let DynamicTargetError::MissingFolder { plan } = *error else {
                panic!("plan")
            };
            break plan;
        }
        assert!(Instant::now() < until, "activation watchdog");
        std::thread::yield_now();
    };
    let args = json!({"id":id,"capture":context,"expected":plan.resolved.target,"intent":"desktop-missing"});
    Fx {
        state,
        native,
        args,
        root,
        _stores: stores,
    }
}
#[test]
fn confirmation_native_lookup_releases_actual_desktop_mutex_and_refuses_without_effects() {
    let f = fixture();
    let before = super::ask(&f.state, Query::Workspace).expect("before");
    f.native.state.lock().expect("gate").0 = true;
    let host = f.state.clone();
    let args = f.args.clone();
    let worker = std::thread::spawn(move || execute(&host, "hotlist.create_missing_folder", args));
    let g = f.native.state.lock().expect("gate");
    let (g, t) = f
        .native
        .changed
        .wait_timeout_while(g, Duration::from_secs(10), |s| !s.1)
        .expect("entered");
    assert!(!t.timed_out());
    drop(g);
    let host = f.state.clone();
    let native = f.native.clone();
    let reader = std::thread::spawn(move || {
        let result = super::ask(&host, Query::Workspace).expect("responsive query");
        let mut g = native.state.lock().expect("gate");
        let still_blocked = !g.2;
        g.2 = true;
        native.changed.notify_all();
        (result, still_blocked)
    });
    let native = f.native.clone();
    let watchdog = std::thread::spawn(move || {
        let g = native.state.lock().expect("gate");
        let (mut g, _) = native
            .changed
            .wait_timeout_while(g, Duration::from_secs(3), |s| !s.2)
            .expect("watchdog");
        g.2 = true;
        native.changed.notify_all();
    });
    let (observed, blocked) = reader.join().expect("reader");
    watchdog.join().expect("watchdog");
    let error = worker.join().expect("worker").expect_err("confirmation");
    assert_eq!(
        error.kind,
        quickthorn_api::ApiErrorKind::ConfirmationRequired
    );
    assert!(
        blocked,
        "actual query must finish before blocked native snapshot is released"
    );
    assert_eq!(observed, before);
    assert!(!f.root.path().join("2026").exists());
    assert!(f
        .state
        .with_workspace(|ws, _, _| ws.engine().expect("engine").jobs().is_empty()));
}
#[test]
fn confirmed_desktop_dispatch_uses_normal_jobs_and_opens_actual_created_folder() {
    let f = fixture();
    let mut args = f.args.clone();
    args["confirmed"] = json!(true);
    execute(&f.state, "hotlist.create_missing_folder", args).expect("confirmation accepted");
    let until = Instant::now() + Duration::from_secs(15);
    let result = loop {
        let QueryResult::MissingFolderCreation(r) = super::ask(
            &f.state,
            Query::MissingFolderCreation {
                intent: "desktop-missing".into(),
            },
        )
        .expect("status") else {
            panic!("creation")
        };
        if r.status != quickthorn_api::MissingFolderCreationStatus::Pending {
            break r;
        }
        assert!(Instant::now() < until, "chain watchdog");
        std::thread::yield_now();
    };
    assert_eq!(
        result.status,
        quickthorn_api::MissingFolderCreationStatus::Opened,
        "{result:?}"
    );
    assert_eq!(result.created.len(), result.plan.missing.len());
    assert!(f.root.path().join("2026/11").is_dir());
    f.state.with_workspace(|ws, _, _| {
        let engine = ws.engine().expect("engine");
        let jobs = engine.jobs();
        assert_eq!(jobs.len(), result.created.len());
        // A job says it is completed a moment before the engine lets go of it,
        // and Undo is busy until then.
        for job in &jobs {
            engine.wait_terminal(job.id);
            assert_eq!(job.state, quickthorn_ops::JobState::Completed);
            assert_eq!(job.progress.items_done, 1);
        }
        match engine.undo_status() {
            quickthorn_ops::EngineUndoStatus::Ready(d) => {
                assert_eq!(d.source_job_id(), jobs.last().expect("latest").id);
                for job in jobs {
                    assert_eq!(
                        engine
                            .undo_facts(job.id)
                            .expect("normal Undo receipt")
                            .effects()
                            .len(),
                        1
                    );
                }
            }
            quickthorn_ops::EngineUndoStatus::Unavailable(_) => assert!(
                engine.provider().stable_undo_identity().is_none()
                    || !engine.provider().capabilities().strong_mutation_proof,
                "ordinary platform refusal must have a real provider cause"
            ),
            status => panic!("normal terminal Undo status: {status:?}"),
        }
    });
}
