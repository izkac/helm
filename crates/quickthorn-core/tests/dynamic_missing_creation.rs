//! Task 4.7: retained missing intents, real sequential Mkdir jobs and Undo.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{
    Command, FavoriteMutation, FavoritePlace, FavoritePlaceTarget, FavoriteRecord, Query,
};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_ops::{Engine, EngineUndoStatus, JobState, Journal, ProviderIdentity};
use quickthorn_testkit::{
    FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs, FaultRule, OpKind,
};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsProvider};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn path(s: &str) -> VPath {
    VPath::from_os_path(std::path::Path::new(&format!(
        "{}{s}",
        if cfg!(windows) {
            "C:/missing/"
        } else {
            "/missing/"
        }
    )))
    .expect("path")
}
fn parent(p: &VPath) -> Option<VPath> {
    let parts = p.segments();
    (!parts.is_empty()).then(|| VPath::from_segments(parts[..parts.len() - 1].to_vec()))
}
fn local(s: &str) -> Value {
    json!(favorite_local_target(&path(s)))
}
fn template(s: &str) -> Value {
    json!({"kind":"template","template":s})
}
struct Fx {
    ws: Workspace,
    store: FavoriteStore,
    vfs: Arc<FakeVfs>,
    engine: Arc<Engine>,
    env: Arc<FakeEnvLookup>,
    _dir: tempfile::TempDir,
}
fn fixture(workers: usize, faults: Vec<FaultRule>) -> Fx {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(&path("").display())
            .dir(&path("source").display())
            .dir(&path("other").display())
            .dir(&path("base").display())
            .dir(&path("alternate").display())
            .file(&path("source/.git").display(), 0)
            .build()
            .with_kind(ProviderKind::Local),
    );
    for fault in faults {
        vfs.schedule(fault);
    }
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("source"), path("other")).expect("workspace");
    let dir = tempfile::tempdir().expect("dir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("attach");
    let engine = Arc::new(
        Engine::open_with_provider_identity(
            vfs.clone(),
            ProviderIdentity::new("fake:dynamic-missing"),
            Journal::open(dir.path().join("queue.jsonl")).expect("journal"),
            ws.job_event_sink(),
        )
        .expect("engine")
        .with_max_concurrent(workers),
    );
    ws.attach_engine(engine.clone());
    let env = Arc::new(FakeEnvLookup::default());
    env.set(
        "ROOT",
        Some(
            std::path::PathBuf::from(if cfg!(windows) {
                "C:/missing/base"
            } else {
                "/missing/base"
            })
            .into_os_string(),
        ),
    );
    ws.set_env_lookup(env.clone());
    ws.set_local_calendar(Arc::new(FakeLocalCalendar::new(
        quickthorn_core::LocalDate::new(2026, 11, 5),
    )));
    Fx {
        ws,
        store,
        vfs,
        engine,
        env,
        _dir: dir,
    }
}
fn exec(ws: &mut Workspace, id: &str, args: Value) -> Result<Value, quickthorn_api::ApiError> {
    let c: Command =
        serde_json::from_value(json!({"Execute":{"id":id,"args":args}})).expect("command");
    quickthorn_core::handle_command(ws, &quickthorn_core::build_registry().expect("registry"), c)
        .map(|r| json!(r))
}
fn query(ws: &mut Workspace, value: Value) -> Result<Value, quickthorn_api::ApiError> {
    let q: Query = serde_json::from_value(value).expect("query contract");
    quickthorn_core::handle_query(
        Some(ws),
        &quickthorn_core::build_registry().expect("registry"),
        &quickthorn_core::default_keymap().expect("keymap"),
        q,
    )
    .map(|r| json!(r))
}
fn add(f: &mut Fx, target: Value) -> String {
    let p = |v| FavoritePlaceTarget {
        target: serde_json::from_value(v).expect("target"),
        view: None,
    };
    let place = if target["kind"] == "pair" {
        FavoritePlace::Pair {
            left: p(target["left"].clone()),
            right: p(target["right"].clone()),
        }
    } else {
        FavoritePlace::Folder(p(target))
    };
    let (_, r) = f
        .store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    id: String::new(),
                    name: format!("record-{}", f.store.load().expect("load").entries().len()),
                    place,
                    group_id: None,
                    alias: None,
                    quick_key: None,
                },
            },
        )
        .expect("save");
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    r.record_id.expect("id")
}
fn wait_open(ws: &mut Workspace, r: Value) -> Value {
    let mut r = r["FolderOpen"].clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    while r["status"] == "pending" {
        assert!(Instant::now() < deadline, "hung activation {r}");
        std::thread::yield_now();
        r = json!(ws
            .folder_open_result(r["intent"].as_str().expect("intent"))
            .expect("status"));
    }
    r
}
fn missing(f: &mut Fx, text: &str, intent: &str) -> (String, Value, Value) {
    let id = add(f, template(text));
    let capture = json!(f.ws.capture_folder_context(None));
    let r = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"intent":intent,"context":capture}),
    )
    .expect("open accepted");
    let r = wait_open(&mut f.ws, r);
    assert_eq!(r["status"], "missing_folder", "{r}");
    let plan = r["error"]["kind"]["DynamicTarget"]["error"]["plan"].clone();
    assert!(plan.is_object(), "typed plan {r}");
    (id, capture, plan)
}
fn args(id: &str, capture: &Value, plan: &Value, intent: &str, confirmed: bool) -> Value {
    json!({"id":id,"expected":plan["resolved"]["target"],"capture":capture,"intent":intent,"confirmed":confirmed})
}
/// A job counts as finished a moment before its Undo step is there.
fn undo_gets(engine: &quickthorn_ops::Engine, wanted: impl Fn(&EngineUndoStatus) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if wanted(&engine.undo_status()) {
            return true;
        }
        std::thread::yield_now();
    }
    false
}
fn undo_gets_ready(engine: &quickthorn_ops::Engine) -> bool {
    undo_gets(engine, |status| {
        matches!(status, EngineUndoStatus::Ready(_))
    })
}
fn creation(f: &mut Fx, intent: &str) -> Value {
    let mut r = query(
        &mut f.ws,
        json!({"MissingFolderCreation":{"intent":intent}}),
    )
    .expect("creation query")["MissingFolderCreation"]
        .clone();
    let deadline = Instant::now() + Duration::from_secs(20);
    while r["status"] == "pending" {
        assert!(Instant::now() < deadline, "hung chain {r}");
        std::thread::yield_now();
        r = query(
            &mut f.ws,
            json!({"MissingFolderCreation":{"intent":intent}}),
        )
        .expect("status")["MissingFolderCreation"]
            .clone();
    }
    r
}

#[test]
#[cfg(any(windows, unix))]
fn group4_r1_native_identity_final_missing_open_follows_real_successful_job() {
    let mut f = fixture(1, vec![]);
    #[cfg(windows)]
    let child = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[b'n' as u16, 0xd800])
    };
    #[cfg(unix)]
    let child = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'n', 0xff])
    };
    let mut base = path("base");
    let mut native = std::ffi::OsString::from(if cfg!(windows) {
        "C:/missing/base"
    } else {
        "/missing/base"
    });
    for _ in 0..1400 {
        base.push(child.clone().into());
        native.push("/");
        native.push(&child);
        f.vfs.mkdir(&base).expect("native base");
    }
    #[cfg(windows)]
    let bytes = {
        use std::os::windows::ffi::OsStrExt;
        native.encode_wide().count() * 2
    };
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        native.as_bytes().len()
    };
    let mut target = base.clone();
    target.push("created".into());
    assert!(
        bytes <= 32767 && bytes + "created/".len() * if cfg!(windows) { 2 } else { 1 } <= 32768
    );
    assert!(
        serde_json::to_vec(&favorite_local_target(&target))
            .expect("json")
            .len()
            > 65536
    );
    f.env.set("ROOT", Some(native));
    let (id, capture, plan) = missing(&mut f, "{env:ROOT}/created", "r1-missing");
    assert_eq!(
        plan["resolved"]["target"],
        json!(favorite_local_target(&target))
    );
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &capture, &plan, "r1-missing", true),
    )
    .expect("confirmed");
    let result = creation(&mut f, "r1-missing");
    assert_eq!(result["status"], "opened");
    assert!(f.vfs.metadata(&target).expect("actual directory").is_dir());
    let jobs = f.engine.jobs();
    assert_eq!(
        jobs.len(),
        plan["missing"].as_array().expect("missing").len()
    );
    assert!(jobs.iter().all(|j| j.state == JobState::Completed));
    assert_eq!(
        f.ws.column(quickthorn_api::PaneSide::Left)
            .active()
            .file()
            .expect("arrival")
            .path(),
        &target
    );
}
#[test]
fn activation_plans_literal_date_suffix_without_mutation_and_confirmation_names_full_path() {
    let mut f = fixture(1, vec![]);
    let before = f.ws.session_snapshot();
    let (id, capture, plan) = missing(&mut f, "{env:ROOT}/{yyyy}/{mm}", "plan");
    assert_eq!(plan["resolved"]["target"], local("base/2026/11"));
    assert_eq!(plan["existing_ancestor"], local("base"));
    assert_eq!(
        plan["missing"],
        json!([{"kind":"text","value":"2026"},{"kind":"text","value":"11"}])
    );
    assert_eq!(plan["creatable"], true);
    let e = exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &capture, &plan, "plan", false),
    )
    .expect_err("confirmation");
    assert_eq!(e.kind, quickthorn_api::ApiErrorKind::ConfirmationRequired);
    assert_eq!(e.target.as_deref(), plan["resolved"]["path"].as_str());
    assert!(f.engine.jobs().is_empty());
    assert!(f.vfs.metadata(&path("base/2026")).is_err());
    assert_eq!(before, f.ws.session_snapshot());
}
#[test]
fn real_jobs_are_sequential_at_engine_widths_one_and_four_and_latest_job_owns_undo() {
    for workers in [1, 4] {
        let (hang, gate) = FaultRule::hang(OpKind::Mkdir);
        let mut f = fixture(workers, vec![hang.on_path(&path("base/2026"))]);
        let (id, capture, plan) = missing(&mut f, "{env:ROOT}/{yyyy}/{mm}", "chain");
        let a = args(&id, &capture, &plan, "chain", true);
        let r = exec(&mut f.ws, "hotlist.create_missing_folder", a.clone()).expect("accept");
        assert_eq!(r["MissingFolderCreation"]["status"], "pending");
        assert!(gate.wait_until_entered(Duration::from_secs(10)));
        assert_eq!(f.engine.jobs().len(), 1);
        for _ in 0..4 {
            let _ = query(
                &mut f.ws,
                json!({"MissingFolderCreation":{"intent":"chain"}}),
            )
            .expect("query");
        }
        assert_eq!(
            f.engine.jobs().len(),
            1,
            "no next job before first completion"
        );
        exec(&mut f.ws, "hotlist.create_missing_folder", a.clone()).expect("coalesced");
        assert_eq!(f.engine.jobs().len(), 1);
        let mut changed = a.clone();
        changed["mode"] = json!("new_tab");
        assert!(exec(&mut f.ws, "hotlist.create_missing_folder", changed).is_err());
        gate.release();
        let r = creation(&mut f, "chain");
        assert_eq!(r["status"], "opened", "{r}");
        let created = r["created"].as_array().expect("proof");
        assert_eq!(
            created.len(),
            plan["missing"].as_array().expect("missing").len()
        );
        let jobs = f.engine.jobs();
        assert_eq!(jobs.len(), created.len());
        for (i, p) in ["base/2026", "base/2026/11"].iter().enumerate() {
            // Undo is busy until the engine lets go of the finished job.
            f.engine.wait_terminal(jobs[i].id);
            assert!(f.vfs.metadata(&path(p)).expect("real effect").is_dir());
            assert_eq!(created[i]["target"], local(p));
            assert_eq!(created[i]["job"], json!(jobs[i].id));
            assert_eq!(jobs[i].state, JobState::Completed);
            assert_eq!(
                f.engine
                    .undo_facts(jobs[i].id)
                    .expect("undo facts")
                    .effects()
                    .len(),
                1
            );
        }
        assert!(undo_gets(
            &f.engine,
            |status| matches!(status, EngineUndoStatus::Ready(d) if d.source_job_id()==jobs.last().expect("last").id)
        ));
        assert_eq!(
            f.ws.column(quickthorn_api::PaneSide::Left)
                .active()
                .file()
                .expect("arrival")
                .path(),
            &path("base/2026/11")
        );
        exec(&mut f.ws, "hotlist.create_missing_folder", a).expect("terminal coalescence");
        assert_eq!(f.engine.jobs().len(), created.len());
        let undo = f.engine.submit_undo().expect("ordinary undo");
        assert_eq!(f.engine.wait(undo), Some(JobState::Completed));
        assert!(f.vfs.metadata(&path("base/2026/11")).is_err());
        assert!(f.vfs.metadata(&path("base/2026")).is_ok());
    }
}
#[test]
fn eight_missing_segments_are_creatable_but_nine_exhaust_exactly_eight_ancestor_probes() {
    for count in [8, 9] {
        let mut f = fixture(1, vec![]);
        let suffix = (0..count)
            .map(|n| format!("s{n}"))
            .collect::<Vec<_>>()
            .join("/");
        let leaf = path(&format!("base/{suffix}"));
        let mut cursor = parent(&leaf).expect("parent");
        let mut probes = Vec::new();
        for _ in 0..8 {
            probes.push(cursor.clone());
            if let Some(p) = parent(&cursor) {
                cursor = p
            } else {
                break;
            }
        }
        for p in &probes {
            f.vfs
                .schedule(FaultRule::delay(OpKind::Metadata, Duration::ZERO).on_path(p));
        }
        let (_, _, p) = missing(
            &mut f,
            &format!("{{env:ROOT}}/{suffix}"),
            &format!("bound-{count}"),
        );
        let calls: u64 = f.vfs.fault_reports().iter().map(|r| r.calls_seen).sum();
        assert_eq!(
            calls,
            probes.len() as u64,
            "one bounded ancestor request per level"
        );
        assert_eq!(p["creatable"], json!(count == 8));
        if count == 9 {
            assert_eq!(p["blocked_by"], "probe_limit");
            assert!(p.get("existing_ancestor").is_none());
        }
        assert!(f.engine.jobs().is_empty());
    }
}
#[test]
fn environment_inside_missing_suffix_is_never_creatable_even_when_embedded() {
    for tail in ["{env:PART}", "prefix-{env:PART}", "{env:PART}/literal"] {
        let mut f = fixture(1, vec![]);
        f.env.set("PART", Some("foreign".into()));
        let (_, _, p) = missing(&mut f, &format!("{{env:ROOT}}/{tail}"), "env-tail");
        assert_eq!(p["creatable"], false);
        assert_eq!(p["blocked_by"], "non_literal_or_date");
        assert!(f.engine.jobs().is_empty());
    }
}
#[test]
fn missing_environment_and_known_bases_are_never_created() {
    for known in [false, true] {
        let mut f = fixture(1, vec![]);
        f.env.set(
            "ROOT",
            Some(
                if cfg!(windows) {
                    "C:/missing/absent"
                } else {
                    "/missing/absent"
                }
                .into(),
            ),
        );
        if known {
            let folders = Arc::new(FakeKnownFolders::default());
            folders.set(
                quickthorn_core::NativeKnownFolder::Documents,
                Ok(std::path::PathBuf::from(if cfg!(windows) {
                    "C:/missing/absent"
                } else {
                    "/missing/absent"
                })),
            );
            f.ws.set_known_folders(folders);
        }
        let (id, c, p) = missing(
            &mut f,
            if known {
                "{documents}/Inbox"
            } else {
                "{env:ROOT}/Inbox"
            },
            "base",
        );
        assert_eq!(p["creatable"], false);
        assert_eq!(p["blocked_by"], "missing_base");
        assert_eq!(p["base"], local("absent"));
        assert!(exec(
            &mut f.ws,
            "hotlist.create_missing_folder",
            args(&id, &c, &p, "base", true)
        )
        .is_err());
        assert!(f.engine.jobs().is_empty());
    }
}
#[test]
fn arbitrary_or_expired_intent_cannot_supply_a_client_plan() {
    let mut f = fixture(1, vec![]);
    let id = add(&mut f, template("{env:ROOT}/missing"));
    let c = json!(f.ws.capture_folder_context(None));
    let e=exec(&mut f.ws,"hotlist.create_missing_folder",json!({"id":id,"expected":local("base/missing"),"capture":c,"intent":"invented","confirmed":true})).expect_err("no retained intent");
    assert_eq!(
        json!(e)["kind"]["DynamicTarget"]["error"]["kind"],
        "resolution_expired"
    );
    assert!(f.engine.jobs().is_empty());
}
#[test]
fn changed_record_identity_is_stale_even_when_the_concrete_path_matches() {
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/literal", "identity");
    let mut r = f
        .store
        .load()
        .expect("load")
        .get_id(&id)
        .expect("record")
        .clone();
    r.name.push_str(" changed");
    f.store
        .mutate(None, FavoriteMutation::Edit { record: r })
        .expect("edit");
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    let e = exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "identity", true),
    )
    .expect_err("stale");
    assert_eq!(e.kind, quickthorn_api::ApiErrorKind::FolderTargetStale);
    assert!(f.engine.jobs().is_empty());
}
#[test]
fn source_change_after_plan_refuses_confirmation_and_never_redirects() {
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/literal", "source-change");
    f.env.set(
        "ROOT",
        Some(
            if cfg!(windows) {
                "C:/missing/alternate"
            } else {
                "/missing/alternate"
            }
            .into(),
        ),
    );
    let r = exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "source-change", true),
    )
    .expect("typed changed");
    assert_eq!(r["MissingFolderCreation"]["status"], "resolution_changed");
    assert!(f.engine.jobs().is_empty());
    assert!(f.vfs.metadata(&path("alternate/literal")).is_err());
}
#[test]
fn cancellation_settles_current_success_before_publishing_created_prefix_and_stops_next_job() {
    let (hang, gate) = FaultRule::hang(OpKind::Mkdir);
    let mut f = fixture(4, vec![hang.on_path(&path("base/first"))]);
    let before = f.ws.session_snapshot();
    let (id, c, p) = missing(&mut f, "{env:ROOT}/first/second", "cancel");
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "cancel", true),
    )
    .expect("start");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    exec(&mut f.ws, "folders.cancel", json!({"intent":"cancel"})).expect("cancel");
    let r = query(
        &mut f.ws,
        json!({"MissingFolderCreation":{"intent":"cancel"}}),
    )
    .expect("status");
    assert_eq!(r["MissingFolderCreation"]["status"], "pending");
    gate.release();
    let r = creation(&mut f, "cancel");
    assert_eq!(r["status"], "cancelled", "{r}");
    assert_eq!(r["created"].as_array().expect("created").len(), 1);
    assert_eq!(f.engine.jobs().len(), 1);
    assert_eq!(before, f.ws.session_snapshot());
    assert!(undo_gets_ready(&f.engine));
}
#[test]
fn stale_capture_after_inflight_job_keeps_real_success_and_undo_without_next_submission() {
    let (hang, gate) = FaultRule::hang(OpKind::Mkdir);
    let mut f = fixture(4, vec![hang.on_path(&path("base/first"))]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/first/second", "stale");
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "stale", true),
    )
    .expect("start");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    f.ws.navigate(quickthorn_api::PaneSide::Left, path("alternate"))
        .expect("user navigation");
    gate.release();
    let r = creation(&mut f, "stale");
    assert_eq!(r["status"], "stale");
    assert_eq!(r["created"].as_array().expect("created").len(), 1);
    assert_eq!(f.engine.jobs().len(), 1);
    assert!(undo_gets_ready(&f.engine));
}
#[test]
fn registry_exposes_real_creation_handler_but_refuses_all_bindings() {
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/literal", "registry");
    let registry = quickthorn_core::build_registry().expect("registry");
    let a = args(&id, &c, &p, "registry", true);
    assert!(registry
        .validate_args("hotlist.create_missing_folder", &a)
        .is_ok());
    for binding in [Value::Null, a, json!({"id":id})] {
        assert!(registry
            .validate_binding_args("hotlist.create_missing_folder", &binding)
            .is_err());
    }
    assert!(!quickthorn_core::default_keymap()
        .expect("bindings")
        .bindings()
        .any(|(_, b)| b.command == "hotlist.create_missing_folder"));
}

#[test]
fn partial_failure_reports_exact_successful_job_and_leaves_normal_undo() {
    let failure = quickthorn_vfs::VfsError::Io {
        message: "permission denied at second segment".into(),
    };
    let mut f = fixture(
        4,
        vec![FaultRule::fail(OpKind::Mkdir, failure.clone()).on_path(&path("base/first/second"))],
    );
    let before = f.ws.session_snapshot();
    let (id, c, p) = missing(&mut f, "{env:ROOT}/first/second", "failure");
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "failure", true),
    )
    .expect("accept");
    let r = creation(&mut f, "failure");
    assert_eq!(r["status"], "failed", "{r}");
    assert_eq!(r["created"].as_array().expect("proof").len(), 1);
    assert_eq!(r["created"][0]["target"], local("base/first"));
    let jobs = f.engine.jobs();
    assert_eq!(jobs.len(), 2);
    assert_eq!(r["current_job"], json!(jobs[1].id));
    assert_eq!(r["error"]["kind"], "Vfs");
    assert!(r["error"]["reason"]
        .as_str()
        .expect("reason")
        .contains("permission denied"));
    assert_eq!(f.vfs.fault_reports()[0].fired, 1);
    assert!(f.vfs.metadata(&path("base/first")).is_ok());
    assert!(f.vfs.metadata(&path("base/first/second")).is_err());
    assert_eq!(before, f.ws.session_snapshot());
    assert!(undo_gets(
        &f.engine,
        |status| matches!(status, EngineUndoStatus::Ready(d) if d.source_job_id()==jobs[0].id)
    ));
}
#[test]
fn typed_folders_open_preserves_other_new_tab_capture_until_creation_finishes() {
    let mut f = fixture(1, vec![]);
    let id = add(&mut f, template("{env:ROOT}/new"));
    let capture = json!(f.ws.capture_folder_context(None));
    let before = f.ws.column(quickthorn_api::PaneSide::Right).tabs().len();
    let r=exec(&mut f.ws,"folders.open",json!({"destination":{"favorite_id":id,"source":"favorites"},"context":capture,"intent":"typed","mode":"other_new_tab"})).expect("accepted");
    let r = wait_open(&mut f.ws, r);
    assert_eq!(r["status"], "missing_folder");
    let p = r["error"]["kind"]["DynamicTarget"]["error"]["plan"].clone();
    let mut a = args(&id, &capture, &p, "typed", true);
    a["mode"] = json!("other_new_tab");
    exec(&mut f.ws, "hotlist.create_missing_folder", a).expect("create");
    let r = creation(&mut f, "typed");
    assert_eq!(r["status"], "opened");
    assert_eq!(
        f.ws.column(quickthorn_api::PaneSide::Right).tabs().len(),
        before + 1
    );
    assert_eq!(
        f.ws.column(quickthorn_api::PaneSide::Left)
            .active()
            .file()
            .expect("source")
            .path(),
        &path("source")
    );
    assert_eq!(f.ws.active_side(), quickthorn_api::PaneSide::Left);
}
#[test]
fn pair_creation_replays_original_two_sides_and_swap_through_normal_owner() {
    let mut f = fixture(4, vec![]);
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}/new"),"right":local("alternate")}),
    );
    let c = json!(f.ws.capture_folder_context(None));
    let before = f.ws.session_snapshot();
    let e = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"context":c,"intent":"pair","swap":true,"pair_mode":"current_tabs"}),
    )
    .expect_err("missing pair side");
    let e = json!(e);
    let p = e["kind"]["PairSideInvalid"]["dynamic_errors"][0]["error"]["plan"].clone();
    assert_eq!(p["creatable"], true, "{e}");
    assert_eq!(before, f.ws.session_snapshot());
    let mut a = args(&id, &c, &p, "pair", true);
    a["side"] = json!("left");
    a["swap"] = json!(true);
    a["pair_mode"] = json!("current_tabs");
    exec(&mut f.ws, "hotlist.create_missing_folder", a).expect("accepted");
    let r = creation(&mut f, "pair");
    assert_eq!(r["status"], "opened", "{r}");
    assert!(r.get("pair_open").is_some());
    assert!(r.get("open").is_none());
    assert_eq!(
        f.ws.column(quickthorn_api::PaneSide::Left)
            .active()
            .file()
            .expect("left")
            .path(),
        &path("alternate")
    );
    assert_eq!(
        f.ws.column(quickthorn_api::PaneSide::Right)
            .active()
            .file()
            .expect("right")
            .path(),
        &path("base/new")
    );
    assert_eq!(f.engine.jobs().len(), 1);
}
#[test]
fn changed_other_pair_side_during_mkdir_prevents_next_job_and_both_pane_changes() {
    let (hang, gate) = FaultRule::hang(OpKind::Mkdir);
    let mut f = fixture(4, vec![hang.on_path(&path("base/first"))]);
    f.env.set(
        "OTHER",
        Some(
            if cfg!(windows) {
                "C:/missing/other"
            } else {
                "/missing/other"
            }
            .into(),
        ),
    );
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}/first/second"),"right":template("{env:OTHER}")}),
    );
    let c = json!(f.ws.capture_folder_context(None));
    let before = f.ws.session_snapshot();
    let e = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"context":c,"intent":"pair-change"}),
    )
    .expect_err("missing pair");
    let p = json!(e)["kind"]["PairSideInvalid"]["dynamic_errors"][0]["error"]["plan"].clone();
    let mut a = args(&id, &c, &p, "pair-change", true);
    a["side"] = json!("left");
    exec(&mut f.ws, "hotlist.create_missing_folder", a).expect("start");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    f.env.set(
        "OTHER",
        Some(
            if cfg!(windows) {
                "C:/missing/alternate"
            } else {
                "/missing/alternate"
            }
            .into(),
        ),
    );
    gate.release();
    let r = creation(&mut f, "pair-change");
    assert_eq!(r["status"], "resolution_changed");
    assert!(
        r["error"]["kind"]["PairResolutionChanged"].is_object(),
        "typed changed pair: {r}"
    );
    assert_eq!(r["created"].as_array().expect("created").len(), 1);
    assert_eq!(before, f.ws.session_snapshot());
    assert_eq!(f.engine.jobs().len(), 1);
}
#[test]
fn slow_missing_probes_and_confirmation_run_outside_actual_workspace_mutex() {
    use std::sync::Mutex;
    let mut f = fixture(1, vec![]);
    let id = add(&mut f, template("{env:ROOT}/first/second"));
    let capture = json!(f.ws.capture_folder_context(None));
    let vfs = f.vfs.clone();
    let (hang, gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(hang.on_path(&path("base/first")));
    let ws = Arc::new(Mutex::new(f.ws));
    let r = exec(
        &mut ws.lock().expect("lock"),
        "hotlist.go",
        json!({"id":id,"intent":"slow","context":capture}),
    )
    .expect("accept");
    assert_eq!(r["FolderOpen"]["status"], "pending");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    {
        let mut guard = ws.try_lock().expect("activation released actual mutex");
        guard
            .navigate(quickthorn_api::PaneSide::Left, path("alternate"))
            .expect("move capture");
    }
    gate.release();
    let r = wait_open(&mut ws.lock().expect("lock"), r);
    assert_eq!(r["status"], "stale");
    assert!(f.engine.jobs().is_empty());
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/first/second", "confirm-lock");
    let (hang, gate) = FaultRule::hang(OpKind::Metadata);
    f.vfs.schedule(hang.on_path(&path("base/first")));
    let ws = Arc::new(Mutex::new(f.ws));
    let a = args(&id, &c, &p, "confirm-lock", true);
    let prepared = ws
        .lock()
        .expect("lock")
        .prepare_missing_folder_command(
            &quickthorn_core::build_registry().expect("registry"),
            "hotlist.create_missing_folder",
            &a,
        )
        .expect("prepare")
        .expect("work");
    let worker = std::thread::spawn(move || prepared.perform());
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    {
        let mut guard = ws.try_lock().expect("confirmation released actual mutex");
        guard
            .navigate(quickthorn_api::PaneSide::Left, path("alternate"))
            .expect("move capture");
    }
    gate.release();
    let e = ws
        .lock()
        .expect("lock")
        .finish_missing_folder_preparation(worker.join().expect("worker"))
        .expect_err("stale finish");
    assert_eq!(e, quickthorn_core::CoreError::FolderTargetStale);
    assert!(f.engine.jobs().is_empty());
}
#[test]
fn metadata_permission_type_and_provider_failures_never_turn_into_creatable_plans() {
    for failure in [
        quickthorn_vfs::VfsError::Io {
            message: "permission denied".into(),
        },
        quickthorn_vfs::VfsError::Unsupported { op: "metadata" },
        quickthorn_vfs::VfsError::NotADirectory {
            path: path("base/new").display(),
        },
    ] {
        let mut f = fixture(
            1,
            vec![FaultRule::fail(OpKind::Metadata, failure.clone()).on_path(&path("base/new"))],
        );
        let id = add(&mut f, template("{env:ROOT}/new"));
        let before = f.ws.session_snapshot();
        let r = exec(
            &mut f.ws,
            "hotlist.go",
            json!({"id":id,"intent":"permission"}),
        )
        .expect("accept");
        let r = wait_open(&mut f.ws, r);
        assert_eq!(r["status"], "failed");
        assert_eq!(r["error"]["kind"], "Vfs");
        assert_eq!(before, f.ws.session_snapshot());
        assert!(f.engine.jobs().is_empty());
        assert_eq!(f.vfs.fault_reports()[0].calls_seen, 1);
    }
}
#[test]
fn creation_rechecks_routing_capture_and_every_immutable_argument_before_effects() {
    for field in [
        "id",
        "side",
        "mode",
        "pair_mode",
        "swap",
        "expected",
        "capture",
    ] {
        let mut f = fixture(1, vec![]);
        let (id, c, p) = missing(&mut f, "{env:ROOT}/new", "immutable");
        let mut a = args(&id, &c, &p, "immutable", true);
        a[field] = match field {
            "id" => json!("another-record"),
            "side" => json!("left"),
            "mode" => json!("new_tab"),
            "pair_mode" => json!("new_tabs"),
            "swap" => json!(true),
            "expected" => local("alternate/new"),
            "capture" => {
                let mut c = c.clone();
                c["source"]["route_generation"] = json!(999999);
                c
            }
            _ => unreachable!(),
        };
        let e =
            exec(&mut f.ws, "hotlist.create_missing_folder", a).expect_err("immutable mismatch");
        assert_eq!(
            e.kind,
            quickthorn_api::ApiErrorKind::FolderTargetStale,
            "{field}"
        );
        assert!(f.engine.jobs().is_empty());
    }
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/new", "routing");
    f.ws.mounted_provider()
        .mount(path("alternate"), f.vfs.clone());
    let e = exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "routing", true),
    )
    .expect_err("routing stale");
    assert_eq!(e.kind, quickthorn_api::ApiErrorKind::FolderTargetStale);
    assert!(f.engine.jobs().is_empty());
}
#[test]
fn retained_plans_evict_at_bounded_owner_limit_and_status_observations_do_no_io() {
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/new", "evict-0");
    for n in 1..=32 {
        let r = exec(
            &mut f.ws,
            "hotlist.go",
            json!({"id":id,"intent":format!("evict-{n}")}),
        )
        .expect("open");
        assert_eq!(wait_open(&mut f.ws, r)["status"], "missing_folder");
    }
    let e = exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "evict-0", true),
    )
    .expect_err("evicted");
    assert_eq!(
        json!(e)["kind"]["DynamicTarget"]["error"]["kind"],
        "resolution_expired"
    );
    let calls = f.env.calls().len();
    for _ in 0..4 {
        let _ = query(&mut f.ws, json!({"Commands":{"query":"missing"}}))
            .expect("metadata enumeration");
    }
    assert_eq!(f.env.calls().len(), calls);
    assert!(f.engine.jobs().is_empty());
}
#[test]
fn changed_result_is_retained_and_querying_it_does_not_restart_native_or_vfs_work() {
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/new", "changed-query");
    f.env.set(
        "ROOT",
        Some(
            if cfg!(windows) {
                "C:/missing/alternate"
            } else {
                "/missing/alternate"
            }
            .into(),
        ),
    );
    let r = exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "changed-query", true),
    )
    .expect("changed");
    assert_eq!(r["MissingFolderCreation"]["status"], "resolution_changed");
    let calls = f.env.calls().len();
    for _ in 0..4 {
        let q = query(
            &mut f.ws,
            json!({"MissingFolderCreation":{"intent":"changed-query"}}),
        )
        .expect("retained changed");
        assert_eq!(q, r);
    }
    assert_eq!(f.env.calls().len(), calls);
    assert!(f.engine.jobs().is_empty());
}

#[test]
fn ordinary_mkdir_planning_never_holds_workspace_mutex() {
    use std::sync::Mutex;
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/new", "submit-lock");
    let (hang, gate) = FaultRule::hang(OpKind::Metadata);
    f.vfs
        .schedule(hang.on_path(&path("base/new")).after_calls(1));
    let a = args(&id, &c, &p, "submit-lock", true);
    let ws = Arc::new(Mutex::new(f.ws));
    let prepared = ws
        .lock()
        .expect("lock")
        .prepare_missing_folder_command(
            &quickthorn_core::build_registry().expect("registry"),
            "hotlist.create_missing_folder",
            &a,
        )
        .expect("prepare")
        .expect("work");
    let outcome = prepared.perform();
    let worker_ws = ws.clone();
    let worker = std::thread::spawn(move || {
        worker_ws
            .lock()
            .expect("lock")
            .finish_missing_folder_preparation(outcome)
    });
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    let free = ws.try_lock().is_ok();
    gate.release();
    worker.join().expect("finish worker").expect("accepted");
    assert!(
        free,
        "Mkdir's normal planning must run on the Engine worker, outside the host mutex"
    );
    let job = f.engine.jobs()[0].id;
    assert_eq!(f.engine.wait(job), Some(JobState::Completed));
}
#[test]
fn group_entry_create_is_a_distinct_captured_single_open_and_does_not_replay_group() {
    let mut f = fixture(1, vec![]);
    f.store
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: String::new(),
                    name: "group".into(),
                },
            },
        )
        .expect("group");
    let group = f.store.load().expect("load group").groups()[0].id.clone();
    let missing_id = add(&mut f, template("{env:ROOT}/new"));
    let good_id = add(&mut f, local("alternate"));
    for id in [&missing_id, &good_id] {
        let mut record = f
            .store
            .load()
            .expect("load")
            .get_id(id)
            .expect("record")
            .clone();
        record.group_id = Some(group.clone());
        f.store
            .mutate(None, FavoriteMutation::Edit { record })
            .expect("group member");
    }
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    let c = json!(f.ws.capture_folder_context(None));
    let r = exec(
        &mut f.ws,
        "hotlist.open_group",
        json!({"group_id":group,"context":c,"intent":"missing-group","generation":1}),
    )
    .expect("partial group");
    let entry = r["GroupOpen"]["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|e| e["id"] == missing_id)
        .expect("missing entry");
    let resolution = &entry["resolution"];
    let intent = resolution["intent"]
        .as_str()
        .expect("distinct entry intent");
    let p = resolution["outcome"]["error"]["kind"]["DynamicTarget"]["error"]["plan"].clone();
    assert_eq!(p["creatable"], true, "{r}");
    let before = f.ws.column(quickthorn_api::PaneSide::Left).tabs().len();
    let mut a = args(&missing_id, &c, &p, intent, true);
    a["mode"] = json!("new_tab");
    exec(&mut f.ws, "hotlist.create_missing_folder", a).expect("create");
    let r = creation(&mut f, intent);
    assert_eq!(r["status"], "opened", "{r}");
    assert!(r.get("open").is_some());
    assert!(r.get("pair_open").is_none());
    assert_eq!(
        f.ws.column(quickthorn_api::PaneSide::Left).tabs().len(),
        before + 1
    );
    assert_eq!(f.engine.jobs().len(), 1);
}
struct Timestamped(Arc<FakeVfs>);
impl VfsProvider for Timestamped {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.0.capabilities()
        }
    }
    fn metadata(&self, p: &VPath) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
        self.0.metadata(p)
    }
    fn list(
        &self,
        p: &VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
        Ok(quickthorn_vfs::ListingStream::from_iter(
            self.0.list(p, o)?.map(|r| {
                r.map(|mut e| {
                    e.metadata.mtime = Some(1);
                    e
                })
            }),
        ))
    }
}
#[test]
fn vanished_newest_selection_is_typed_missing_but_never_creatable() {
    let mut f = fixture(1, vec![]);
    f.vfs.mkdir(&path("base/build-1")).expect("candidate");
    f.ws.mounted_provider()
        .mount(VPath::root(), Arc::new(Timestamped(f.vfs.clone())));
    f.vfs.schedule(
        FaultRule::fail(
            OpKind::Metadata,
            quickthorn_vfs::VfsError::NotFound {
                path: path("base/build-1").display(),
            },
        )
        .on_path(&path("base/build-1")),
    );
    let (id, c, p) = missing(&mut f, "{env:ROOT}/{newest:build-*}", "newest");
    assert_eq!(p["creatable"], false);
    assert_eq!(p["blocked_by"], "newest");
    assert!(exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "newest", true)
    )
    .is_err());
    assert!(f.engine.jobs().is_empty());
}
#[test]
fn repository_base_disappearing_after_resolution_is_never_created() {
    let mut f = fixture(1, vec![]);
    f.vfs.schedule(
        FaultRule::fail(
            OpKind::Metadata,
            quickthorn_vfs::VfsError::NotFound {
                path: path("source").display(),
            },
        )
        .on_path(&path("source")),
    );
    let (_, _, p) = missing(&mut f, "{repo}/new", "repo-base");
    assert_eq!(p["base"], local("source"));
    assert_eq!(p["blocked_by"], "missing_base");
    assert_eq!(p["creatable"], false);
    assert!(f.engine.jobs().is_empty());
}
#[test]
fn native_environment_base_and_suffix_identity_survive_without_lossy_reparsing() {
    use std::ffi::OsString;
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[0x64, 0xd800, 0x65])
    };
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![0x64, 0xff, 0x65])
    };
    let mut f = fixture(1, vec![]);
    let mut base = path("base");
    base.push(quickthorn_vfs::VfsName::from(name.clone()));
    f.vfs.mkdir(&base).expect("native base");
    let mut native = std::path::PathBuf::from(if cfg!(windows) {
        "C:/missing/base"
    } else {
        "/missing/base"
    });
    native.push(name.clone());
    f.env.set("ROOT", Some(native.into_os_string()));
    let (id, c, p) = missing(&mut f, "{env:ROOT}/literal/{yyyy}", "native");
    assert_eq!(p["existing_ancestor"], json!(favorite_local_target(&base)));
    assert!(p["base"]["segments"]
        .as_array()
        .expect("native base")
        .iter()
        .any(|s| s["kind"] == "native"));
    assert_eq!(p["creatable"], true);
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "native", true),
    )
    .expect("create");
    let r = creation(&mut f, "native");
    assert_eq!(r["status"], "opened");
    base.push("literal".into());
    base.push("2026".into());
    assert!(f
        .vfs
        .metadata(&base)
        .expect("native domain effect")
        .is_dir());
    assert_eq!(
        f.ws.column(quickthorn_api::PaneSide::Left)
            .active()
            .file()
            .expect("path")
            .path(),
        &base
    );
}

#[test]
fn eight_real_mkdir_receipts_are_in_order_and_published_on_the_workspace_job_bus() {
    let mut f = fixture(4, vec![]);
    let events = f.ws.subscribe();
    let suffix = (0..8).map(|i| format!("s{i}")).collect::<Vec<_>>();
    let (id, c, p) = missing(
        &mut f,
        &format!("{{env:ROOT}}/{}", suffix.join("/")),
        "eight-jobs",
    );
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "eight-jobs", true),
    )
    .expect("accept");
    let r = creation(&mut f, "eight-jobs");
    assert_eq!(r["status"], "opened", "{r}");
    let created = r["created"].as_array().expect("created");
    let jobs = f.engine.jobs();
    assert_eq!(jobs.len(), suffix.len());
    let mut next = path("base");
    for (i, s) in suffix.iter().enumerate() {
        next.push(s.as_str().into());
        assert!(f.vfs.metadata(&next).expect("directory effect").is_dir());
        assert_eq!(created[i]["target"], json!(favorite_local_target(&next)));
        assert_eq!(created[i]["job"], json!(jobs[i].id));
        assert_eq!(
            f.engine
                .undo_facts(jobs[i].id)
                .expect("normal receipt")
                .effects()
                .len(),
            1
        );
    }
    let seen = events
        .drain()
        .into_iter()
        .filter_map(|e| match e {
            quickthorn_core::TaggedEvent::Job { job, .. } => Some(job),
            _ => None,
        })
        .collect::<Vec<_>>();
    for job in &jobs {
        assert!(
            seen.contains(&job.id),
            "real Engine events reach the existing workspace bus"
        );
    }
    assert!(undo_gets(
        &f.engine,
        |status| matches!(status, EngineUndoStatus::Ready(d) if d.source_job_id()==jobs.last().expect("last").id)
    ));
}
#[test]
fn workspace_reconciliation_after_real_job_events_advances_the_chain_without_creation_queries() {
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/first/second", "workspace-loop");
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "workspace-loop", true),
    )
    .expect("accept");
    let first = f.engine.jobs()[0].id;
    assert_eq!(f.engine.wait(first), Some(JobState::Completed));
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        query(&mut f.ws, json!("Workspace")).expect("normal host invalidation query");
        if f.ws
            .column(quickthorn_api::PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path()
            == &path("base/first/second")
        {
            break;
        }
        assert!(
            Instant::now() < until,
            "ordinary Workspace reconciliation must advance after a real completed job"
        );
        std::thread::yield_now();
    }
    assert_eq!(f.engine.jobs().len(), 2);
}

#[test]
fn day_or_environment_change_after_first_effect_stops_without_redirect_or_next_job() {
    for day in [false, true] {
        let (hang, gate) = FaultRule::hang(OpKind::Mkdir);
        let mut f = fixture(4, vec![hang.on_path(&path("base/2026"))]);
        let calendar = Arc::new(FakeLocalCalendar::new(quickthorn_core::LocalDate::new(
            2026, 11, 5,
        )));
        f.ws.set_local_calendar(calendar.clone());
        let before = f.ws.session_snapshot();
        let (id, c, p) = missing(&mut f, "{env:ROOT}/{yyyy}/{mm}", "mid-source");
        exec(
            &mut f.ws,
            "hotlist.create_missing_folder",
            args(&id, &c, &p, "mid-source", true),
        )
        .expect("start");
        assert!(gate.wait_until_entered(Duration::from_secs(10)));
        if day {
            calendar.set(quickthorn_core::LocalDate::new(2027, 1, 1));
        } else {
            f.env.set(
                "ROOT",
                Some(
                    if cfg!(windows) {
                        "C:/missing/alternate"
                    } else {
                        "/missing/alternate"
                    }
                    .into(),
                ),
            );
        }
        gate.release();
        let r = creation(&mut f, "mid-source");
        assert_eq!(r["status"], "resolution_changed", "{r}");
        assert_eq!(r["created"].as_array().expect("proof").len(), 1);
        assert_eq!(r["created"][0]["target"], local("base/2026"));
        assert_eq!(f.engine.jobs().len(), 1);
        assert_eq!(before, f.ws.session_snapshot());
        assert!(undo_gets_ready(&f.engine));
    }
}
#[test]
fn cancellation_during_final_normal_open_remains_cancelled_with_completed_effects() {
    let (hang, gate) = FaultRule::hang(OpKind::Mkdir);
    let mut f = fixture(1, vec![hang.on_path(&path("base/new"))]);
    let before = f.ws.session_snapshot();
    let (id, c, p) = missing(&mut f, "{env:ROOT}/new", "cancel-open");
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "cancel-open", true),
    )
    .expect("accept");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));
    let job = f.engine.jobs()[0].id;
    gate.release();
    assert_eq!(f.engine.wait(job), Some(JobState::Completed));

    // Let destination validation and receipt revalidation finish, then
    // pause the metadata check in the ordinary folder-open worker.
    let (metadata_hang, metadata_gate) = FaultRule::hang(OpKind::Metadata);
    f.vfs
        .schedule(metadata_hang.on_path(&path("base/new")).after_calls(2));
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let r = query(
            &mut f.ws,
            json!({"MissingFolderCreation":{"intent":"cancel-open"}}),
        )
        .expect("status");
        if r["MissingFolderCreation"]["open"]["status"] == "pending" {
            break;
        }
        assert!(
            Instant::now() < until,
            "open should enter ordinary pending owner: {r}"
        );
        std::thread::yield_now();
    }
    assert!(metadata_gate.wait_until_entered(Duration::from_secs(10)));
    exec(&mut f.ws, "folders.cancel", json!({"intent":"cancel-open"})).expect("cancel open");
    metadata_gate.release();
    let r = creation(&mut f, "cancel-open");
    assert_eq!(r["status"], "cancelled", "{r}");
    assert_eq!(
        r["error"]["kind"]["DynamicTarget"]["error"]["kind"],
        "cancelled"
    );
    assert_eq!(r["created"].as_array().expect("proof").len(), 1);
    assert_eq!(f.engine.jobs().len(), 1);
    assert_eq!(before, f.ws.session_snapshot());
    assert!(undo_gets_ready(&f.engine));
}
#[test]
fn availability_is_derived_from_retained_plans_and_performs_zero_resolution_work() {
    let mut f = fixture(1, vec![]);
    let before =
        query(&mut f.ws, json!({"Commands":{"query":"missing dynamic"}})).expect("catalog");
    assert!(
        before["Commands"]
            .as_array()
            .expect("commands")
            .iter()
            .any(|r| r["id"] == "hotlist.create_missing_folder"
                && r["unavailable_reason"].is_string())
    );
    let _ = missing(&mut f, "{env:ROOT}/new", "available");
    let calls = f.env.calls().len();
    for _ in 0..4 {
        let after =
            query(&mut f.ws, json!({"Commands":{"query":"missing dynamic"}})).expect("catalog");
        assert!(after["Commands"]
            .as_array()
            .expect("commands")
            .iter()
            .any(
                |r| r["id"] == "hotlist.create_missing_folder" && r["unavailable_reason"].is_null()
            ));
    }
    assert_eq!(f.env.calls().len(), calls);
    assert!(f.engine.jobs().is_empty());
}

#[test]
fn creation_reresolution_preserves_provider_errors_from_repository_walk() {
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{repo}/new", "repo-error");
    f.vfs.schedule(
        FaultRule::fail(
            OpKind::Metadata,
            quickthorn_vfs::VfsError::Io {
                message: "permission denied during fresh repo walk".into(),
            },
        )
        .on_path(&path("source/.git")),
    );
    let e = exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "repo-error", true),
    )
    .expect_err("typed VFS failure");
    assert_eq!(e.kind, quickthorn_api::ApiErrorKind::Vfs);
    assert!(e.reason.contains("permission denied"));
    assert!(f.engine.jobs().is_empty());
}
#[test]
fn remote_creation_refuses_without_connection_admission_or_provider_work() {
    let mut f = fixture(1, vec![]);
    let id = add(
        &mut f,
        json!({"kind":"remote_template","connection_id":"remote-one","template":"logs/{yyyy}"}),
    );
    let c = json!(f.ws.capture_folder_context(None));
    let before = query(&mut f.ws, json!({"ConnectionAttempts":{}})).expect("attempts");
    f.vfs
        .schedule(FaultRule::delay(OpKind::Metadata, Duration::ZERO));
    let calls = f.env.calls().len();
    let e=exec(&mut f.ws,"hotlist.create_missing_folder",json!({"id":id,"capture":c,"expected":{"kind":"saved_connection","connection_id":"remote-one","relative_path":"logs/2026"},"intent":"remote-no-plan","confirmed":true})).expect_err("no remote plan");
    assert_eq!(
        json!(e)["kind"]["DynamicTarget"]["error"]["kind"],
        "resolution_expired"
    );
    assert_eq!(
        before,
        query(&mut f.ws, json!({"ConnectionAttempts":{}})).expect("after")
    );
    assert_eq!(f.vfs.fault_reports()[0].calls_seen, 0);
    assert_eq!(calls, f.env.calls().len());
    assert!(f.engine.jobs().is_empty());
}

struct Weak(Arc<FakeVfs>);
impl VfsProvider for Weak {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        let mut c = self.0.capabilities();
        c.metadata_no_follow = false;
        c.read_bounded_no_follow = false;
        c.strong_mutation_proof = false;
        c
    }
    fn metadata(&self, p: &VPath) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
        self.0.metadata(p)
    }
    fn list(
        &self,
        p: &VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
        self.0.list(p, o)
    }
    fn mkdir(&self, p: &VPath) -> Result<(), quickthorn_vfs::VfsError> {
        self.0.mkdir(p)
    }
}
#[test]
fn successful_ordinary_mkdir_with_unavailable_undo_is_still_an_actual_created_effect() {
    let mut f = fixture(1, vec![]);
    let weak = Arc::new(Weak(f.vfs.clone()));
    f.ws.mounted_provider().mount(VPath::root(), weak.clone());
    f.engine = Arc::new(
        Engine::open(
            weak,
            Journal::open(f._dir.path().join("weak-queue.jsonl")).expect("journal"),
            f.ws.job_event_sink(),
        )
        .expect("weak engine"),
    );
    f.ws.attach_engine(f.engine.clone());
    let (id, c, p) = missing(&mut f, "{env:ROOT}/first/second", "weak");
    exec(
        &mut f.ws,
        "hotlist.create_missing_folder",
        args(&id, &c, &p, "weak", true),
    )
    .expect("accept");
    let r = creation(&mut f, "weak");
    assert_eq!(r["status"], "opened", "{r}");
    let jobs = f.engine.jobs();
    assert_eq!(jobs.len(), p["missing"].as_array().expect("missing").len());
    assert_eq!(r["created"].as_array().expect("created").len(), jobs.len());
    assert!(f
        .vfs
        .metadata(&path("base/first/second"))
        .expect("actual effect")
        .is_dir());
    for j in jobs {
        assert_eq!(j.state, JobState::Completed);
        assert_eq!(j.progress.items_done, 1);
        assert!(f
            .engine
            .undo_facts(j.id)
            .expect("facts")
            .effects()
            .is_empty());
    }
    assert!(
        undo_gets(&f.engine, |status| matches!(
            status,
            EngineUndoStatus::Unavailable(_)
        )),
        "preserve ordinary provider Undo refusal, never invent reversibility"
    );
}

#[test]
fn cancelling_the_original_missing_intent_retires_unconfirmed_creation_permission() {
    let mut f = fixture(1, vec![]);
    let (id, c, p) = missing(&mut f, "{env:ROOT}/new", "cancel-plan");
    exec(&mut f.ws, "folders.cancel", json!({"intent":"cancel-plan"}))
        .expect("cancel original invocation");
    for confirmed in [false, true] {
        let e = exec(
            &mut f.ws,
            "hotlist.create_missing_folder",
            args(&id, &c, &p, "cancel-plan", confirmed),
        )
        .expect_err("cancelled plan cannot authorize confirmation");
        assert_eq!(
            json!(e)["kind"]["DynamicTarget"]["error"]["kind"],
            "resolution_expired"
        );
    }
    assert!(f.engine.jobs().is_empty());
    assert!(f.vfs.metadata(&path("base/new")).is_err());
}
