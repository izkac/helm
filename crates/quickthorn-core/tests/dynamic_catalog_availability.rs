//! Task 5.2: catalog availability is a cache observation of real retained plans.
#![allow(clippy::expect_used)]
use quickthorn_api::{Command, FavoriteMutation, FavoriteRecord, Query};
use quickthorn_core::{FavoriteStore, Workspace};
use quickthorn_ops::{Engine, Journal};
use quickthorn_testkit::{FakeEnvLookup, FakeLocalCalendar, FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsProvider};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

fn path(suffix: &str) -> VPath {
    VPath::from_os_path(
        &std::path::PathBuf::from(if cfg!(windows) {
            "C:/registry"
        } else {
            "/registry"
        })
        .join(suffix),
    )
    .expect("path")
}
struct Fx {
    ws: Workspace,
    store: FavoriteStore,
    vfs: Arc<FakeVfs>,
    env: Arc<FakeEnvLookup>,
    engine: Arc<Engine>,
    _dir: tempfile::TempDir,
}
fn fixture() -> Fx {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(&path("source").display())
            .dir(&path("other").display())
            .dir(&path("base").display())
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("source"), path("other")).expect("workspace");
    let dir = tempfile::tempdir().expect("dir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("attach");
    let engine = Arc::new(
        Engine::open(
            vfs.clone(),
            Journal::open(dir.path().join("queue.jsonl")).expect("journal"),
            ws.job_event_sink(),
        )
        .expect("engine"),
    );
    ws.attach_engine(engine.clone());
    let env = Arc::new(FakeEnvLookup::default());
    env.set(
        "ROOT",
        Some(
            std::path::PathBuf::from(if cfg!(windows) {
                "C:/registry/base"
            } else {
                "/registry/base"
            })
            .into_os_string(),
        ),
    );
    env.set(
        "ABSENT",
        Some(
            std::path::PathBuf::from(if cfg!(windows) {
                "C:/registry/absent"
            } else {
                "/registry/absent"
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
        env,
        engine,
        _dir: dir,
    }
}
fn exec(ws: &mut Workspace, id: &str, args: Value) -> Result<Value, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute":{"id":id,"args":args}})).expect("command");
    quickthorn_core::handle_command(
        ws,
        &quickthorn_core::build_registry().expect("registry"),
        command,
    )
    .map(|r| json!(r))
}
fn available(f: &mut Fx) -> bool {
    let env = f.env.calls();
    let work = f.ws.dynamic_resolution_work_started();
    let calls = f.vfs.fault_reports();
    let before = f.ws.session_snapshot();
    let result = quickthorn_core::handle_query(
        Some(&mut f.ws),
        &quickthorn_core::build_registry().expect("registry"),
        &quickthorn_core::default_keymap().expect("map"),
        Query::Commands {
            query: Some("missing dynamic".into()),
        },
    )
    .expect("catalog");
    assert_eq!(f.env.calls(), env);
    assert_eq!(f.ws.dynamic_resolution_work_started(), work);
    assert_eq!(f.vfs.fault_reports(), calls);
    assert_eq!(f.ws.session_snapshot(), before);
    json!(result)["Commands"]
        .as_array()
        .expect("commands")
        .iter()
        .find(|c| c["id"] == "hotlist.create_missing_folder")
        .expect("creation command")["unavailable_reason"]
        .is_null()
}
fn add(f: &mut Fx, id: &str, target: Value) {
    let record: FavoriteRecord =
        serde_json::from_value(json!({"id":id,"name":id,"target":target})).expect("record");
    f.store
        .mutate(None, FavoriteMutation::Add { record })
        .expect("save");
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
}
fn activate(f: &mut Fx, text: &str) -> (Value, Value) {
    add(f, "reports", json!({"kind":"template","template":text}));
    let capture = json!(f.ws.capture_folder_context(None));
    let r = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":"reports","intent":"catalog-plan","context":capture}),
    )
    .expect("activation");
    let mut r = r["FolderOpen"].clone();
    let until = Instant::now() + Duration::from_secs(10);
    while r["status"] == "pending" {
        assert!(Instant::now() < until, "activation hung {r}");
        std::thread::yield_now();
        r = json!(f.ws.folder_open_result("catalog-plan").expect("status"));
    }
    (capture, r)
}

#[test]
fn only_retained_creatable_plans_enable_creation_and_confirmation_never_queues_work() {
    let mut f = fixture();
    assert!(!available(&mut f));
    let (capture, result) = activate(&mut f, "{env:ROOT}/{yyyy}/{mm}");
    assert_eq!(result["status"], "missing_folder");
    let plan = &result["error"]["kind"]["DynamicTarget"]["error"]["plan"];
    assert_eq!(plan["creatable"], true);
    assert!(available(&mut f));
    let args = json!({"id":"reports","expected":plan["resolved"]["target"],"capture":capture,"intent":"catalog-plan"});
    let before = f.ws.session_snapshot();
    let err = exec(&mut f.ws, "hotlist.create_missing_folder", args.clone())
        .expect_err("explicit confirmation");
    assert_eq!(err.kind, quickthorn_api::ApiErrorKind::ConfirmationRequired);
    assert_eq!(err.target.as_deref(), plan["resolved"]["path"].as_str());
    assert!(f.engine.jobs().is_empty());
    assert_eq!(f.ws.session_snapshot(), before);
    exec(
        &mut f.ws,
        "folders.cancel",
        json!({"intent":"catalog-plan"}),
    )
    .expect("cancel retained plan");
    assert!(!available(&mut f));
    let mut args = args;
    args["confirmed"] = json!(true);
    assert!(exec(&mut f.ws, "hotlist.create_missing_folder", args).is_err());
    assert!(f.engine.jobs().is_empty());
}

#[test]
fn remote_missing_base_newest_and_over_probe_limit_never_enable_catalog_creation() {
    for (text, blocked) in [
        ("{env:ABSENT}/Reports", "missing_base"),
        ("{env:ROOT}/a/b/c/d/e/f/g/h/i", "probe_limit"),
        ("{env:ROOT}/{newest:build-*}", "no_match"),
    ] {
        let mut f = fixture();
        let (_, result) = activate(&mut f, text);
        let error = &result["error"]["kind"]["DynamicTarget"]["error"];
        if blocked == "no_match" {
            assert_eq!(error["kind"], blocked);
        } else {
            assert_eq!(error["plan"]["blocked_by"], blocked);
            assert_eq!(error["plan"]["creatable"], false);
        }
        for op in [OpKind::Metadata, OpKind::List] {
            f.vfs.schedule(FaultRule::delay(op, Duration::ZERO));
        }
        assert!(!available(&mut f));
        assert!(f.engine.jobs().is_empty());
    }
    let mut f = fixture();
    add(
        &mut f,
        "remote",
        json!({"kind":"remote_template","connection_id":"server-a","template":"logs/{yyyy}"}),
    );
    assert!(!available(&mut f));
    let capture = json!(f.ws.capture_folder_context(None));
    assert!(exec(&mut f.ws,"hotlist.create_missing_folder",json!({"id":"remote","expected":{"kind":"saved_connection","connection_id":"server-a","relative_path":"logs/2026"},"capture":capture,"intent":"unretained","confirmed":true})).is_err());
    assert!(!available(&mut f));
    assert!(f.engine.jobs().is_empty());
    assert!(f.env.calls().is_empty());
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
    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
        self.0.metadata(path)
    }
    fn list(
        &self,
        path: &VPath,
        options: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
        Ok(quickthorn_vfs::ListingStream::from_iter(
            self.0.list(path, options)?.map(|entry| {
                entry.map(|mut entry| {
                    entry.metadata.mtime = Some(1);
                    entry
                })
            }),
        ))
    }
}

#[test]
fn a_retained_missing_newest_selection_still_keeps_the_catalog_unavailable() {
    let mut f = fixture();
    let selected = path("base/build-1");
    f.vfs.mkdir(&selected).expect("candidate");
    f.ws.mounted_provider()
        .mount(VPath::root(), Arc::new(Timestamped(f.vfs.clone())));
    f.vfs.schedule(
        FaultRule::fail(
            OpKind::Metadata,
            quickthorn_vfs::VfsError::NotFound {
                path: selected.display(),
            },
        )
        .on_path(&selected),
    );
    let (_, result) = activate(&mut f, "{env:ROOT}/{newest:build-*}");
    assert_eq!(result["status"], "missing_folder");
    let plan = &result["error"]["kind"]["DynamicTarget"]["error"]["plan"];
    assert_eq!(plan["blocked_by"], "newest");
    assert_eq!(plan["creatable"], false);
    assert!(!available(&mut f));
    assert!(f.engine.jobs().is_empty());
}
