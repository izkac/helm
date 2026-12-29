//! Task 4.6 production pick and alias consumers.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{
    Command, FavoriteMutation, FavoritePlace, FavoritePlaceTarget, FavoriteRecord, PaneSide,
};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeEnvLookup, FakeLocalCalendar, FakeVfs};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};
use std::sync::Arc;
fn path(s: &str) -> VPath {
    VPath::from_os_path(std::path::Path::new(&format!(
        "{}{s}",
        if cfg!(windows) {
            "C:/activation/"
        } else {
            "/activation/"
        }
    )))
    .expect("path")
}
fn local(s: &str) -> Value {
    json!(favorite_local_target(&path(s)))
}
struct Timestamped(Arc<FakeVfs>);
impl quickthorn_vfs::VfsProvider for Timestamped {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            list: true,
            metadata: true,
            ..Default::default()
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
struct Fx {
    ws: Workspace,
    store: FavoriteStore,
    _dir: tempfile::TempDir,
    env: Arc<FakeEnvLookup>,
    vfs: Arc<FakeVfs>,
}
fn fixture() -> Fx {
    let mut b = FakeVfs::builder().dir(&path("").display());
    for s in [
        "source",
        "other",
        "one",
        "two",
        "one/2026",
        "two/2026",
        "source/docs",
    ] {
        b = b
            .dir(&path(s).display())
            .file(&path(&format!("{s}/file")).display(), 1);
    }
    b = b.file(&path("source/.git").display(), 0);
    let vfs = Arc::new(b.build().with_kind(ProviderKind::Local));
    for op in [
        quickthorn_testkit::OpKind::List,
        quickthorn_testkit::OpKind::Metadata,
    ] {
        vfs.schedule(quickthorn_testkit::FaultRule::delay(
            op,
            std::time::Duration::ZERO,
        ));
    }
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(Timestamped(vfs.clone())));
    let mut ws = Workspace::new(mounts, path("source"), path("other")).expect("workspace");
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("attach");
    for pane in [PaneSide::Left, PaneSide::Right] {
        while !ws
            .column(pane)
            .active()
            .file()
            .expect("test fixture")
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    ws.select_all().expect("test fixture");
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            ws.vfs_provider(),
            quickthorn_ops::ProviderIdentity::new("dynamic-picks"),
            quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("test fixture"),
            ws.job_event_sink(),
        )
        .expect("test fixture"),
    );
    ws.attach_engine(engine);
    let env = Arc::new(FakeEnvLookup::default());
    env.set(
        "ROOT",
        Some(
            format!(
                "{}one",
                if cfg!(windows) {
                    "C:/activation/"
                } else {
                    "/activation/"
                }
            )
            .into(),
        ),
    );
    ws.set_env_lookup(env.clone());
    ws.set_local_calendar(Arc::new(FakeLocalCalendar::new(
        quickthorn_core::LocalDate::new(2026, 11, 5),
    )));
    Fx {
        ws,
        store,
        _dir: dir,
        env,
        vfs,
    }
}
fn exec(ws: &mut Workspace, id: &str, args: Value) -> Result<Value, quickthorn_api::ApiError> {
    let c: Command =
        serde_json::from_value(json!({"Execute":{"id":id,"args":args}})).expect("command");
    quickthorn_core::handle_command(ws, &quickthorn_core::build_registry().expect("registry"), c)
        .map(|r| json!(r))
}
fn add(f: &mut Fx, place: Value, group: Option<&str>) -> String {
    let p = |t: Value| FavoritePlaceTarget {
        target: serde_json::from_value(t).expect("target"),
        view: None,
    };
    let place = if place["kind"] == "pair" {
        FavoritePlace::Pair {
            left: p(place["left"].clone()),
            right: p(place["right"].clone()),
        }
    } else {
        FavoritePlace::Folder(p(place["target"].clone()))
    };
    let (_, r) = f
        .store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    id: String::new(),
                    name: format!("favorite-{}", f.store.load().expect("load").entries().len()),
                    place,
                    group_id: group.map(Into::into),
                    alias: Some(format!(
                        "alias{}",
                        f.store.load().expect("load").entries().len()
                    )),
                    quick_key: None,
                },
            },
        )
        .expect("save");
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    r.record_id.expect("id")
}
fn folder(target: Value) -> Value {
    json!({"kind":"folder","target":target})
}
fn template(t: &str) -> Value {
    json!({"kind":"template","template":t})
}
fn pick(f: &mut Fx, destination: Value) -> Result<Value, quickthorn_api::ApiError> {
    exec(&mut f.ws, "folders.resolve", destination).map(|v| v["FolderDestination"].clone())
}
fn expected(r: &Value) -> Value {
    json!({"text":r["text"],"target":r["target"],"store_revision":r["store_revision"],"bare":r["bare"],"directory_intent":r["directory_intent"]})
}
#[test]
fn production_picks_resolve_no_io_and_leave_domain_and_store_unchanged() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}/{yyyy}")), None);
    for pane in [PaneSide::Left, PaneSide::Right] {
        while !f
            .ws
            .column(pane)
            .active()
            .file()
            .expect("test fixture")
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    let before = effects(&mut f.ws);
    let bytes = std::fs::read(f.store.path()).expect("test fixture");
    let calls = f
        .vfs
        .fault_reports()
        .iter()
        .map(|r| r.calls_seen)
        .collect::<Vec<_>>();
    let r = pick(&mut f, json!({"favorite_id":id})).expect("dynamic pick");
    assert_eq!(r["target"], local("one/2026"));
    assert_eq!(f.env.calls(), vec!["ROOT"]);
    assert_eq!(before, effects(&mut f.ws));
    assert_eq!(bytes, std::fs::read(f.store.path()).expect("test fixture"));
    assert_eq!(
        calls,
        f.vfs
            .fault_reports()
            .iter()
            .map(|r| r.calls_seen)
            .collect::<Vec<_>>()
    );
}
#[test]
fn filesystem_pick_is_typed_needs_resolution_without_native_or_provider_work() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}/{newest:*}")), None);
    let before = effects(&mut f.ws);
    let e = pick(&mut f, json!({"favorite_id":id})).expect_err("permission required");
    assert_eq!(
        json!(e)["kind"]["DynamicTarget"]["error"]["kind"],
        "needs_resolution"
    );
    assert!(f.env.calls().is_empty());
    assert_eq!(before, effects(&mut f.ws));
}
#[test]
fn aliases_resolve_base_then_literal_suffix_and_one_shot_uses_same_service() {
    let mut f = fixture();
    add(&mut f, folder(template("{env:ROOT}")), None);
    let rest = "{yyyy}/$ROOT/@other";
    let r = pick(&mut f, json!({"path":format!("@alias0/{rest}")})).expect("alias pick");
    assert_eq!(r["target"], local(&format!("one/{rest}")));
    let index = f.store.load_alias_index().expect("test fixture");
    let parsed = quickthorn_core::parse_alias_path(std::ffi::OsStr::new("@alias0"))
        .expect("test fixture")
        .expect("test fixture");
    // Workspace-free injection uses the same request service as default CLI resolution.
    let base = if cfg!(windows) {
        "C:/activation/one"
    } else {
        "/activation/one"
    };
    let mut record = FavoriteRecord::folder(
        "date",
        "date",
        serde_json::from_value(template(&format!("{}/{{yyyy}}", base))).expect("test fixture"),
    );
    record.alias = Some("date".into());
    let snapshot: quickthorn_core::FavoriteSnapshot =
        serde_json::from_value(json!({"version":3,"revision":8,"favorite":[record]}))
            .expect("test fixture");
    let date_index = quickthorn_core::AliasIndex::new(&snapshot);
    let date_parsed = quickthorn_core::parse_alias_path(std::ffi::OsStr::new("@date/child"))
        .expect("test fixture")
        .expect("test fixture");
    let resolve = |index: &quickthorn_core::AliasIndex,
                   parsed: &quickthorn_core::ParsedAliasPath,
                   env: Arc<dyn quickthorn_core::EnvLookup>| {
        let mut request = quickthorn_core::DynamicResolutionRequest::new(
            env,
            f.ws.known_folders(),
            f.ws.local_calendar(),
        );
        index.resolve_with(
            parsed,
            |_| None,
            |target| {
                let quickthorn_api::FavoriteTarget::Template { template } = target else {
                    panic!("local template")
                };
                let parsed = quickthorn_core::parse_dynamic_template(
                    template,
                    quickthorn_core::TemplateScope::Local,
                )?;
                request
                    .resolve(target, &parsed)
                    .map(|r| r.destination.target)
            },
        )
    };
    let resolved = resolve(&date_index, &date_parsed, f.env.clone()).expect("one shot dynamic");
    assert_eq!(json!(resolved.target), local("one/2026/child"));
    let e = resolve(&index, &parsed, Arc::new(FakeEnvLookup::default()))
        .expect_err("injected undefined variable");
    assert_eq!(json!(e)["error"]["kind"], "undefined_variable");
}
#[test]
fn same_revision_env_change_is_rechecked_by_folder_open_and_find_start() {
    for boundary in ["open", "find"] {
        let mut f = fixture();
        add(&mut f, folder(template("{env:ROOT}")), None);
        let r = pick(&mut f, json!({"path":"@alias0/2026/"})).expect("test fixture");
        let alias = &r["alias"];
        let revision = f.store.load().expect("test fixture").revision();
        f.env.set(
            "ROOT",
            Some(
                if cfg!(windows) {
                    "C:/activation/two"
                } else {
                    "/activation/two"
                }
                .into(),
            ),
        );
        let before = effects(&mut f.ws);
        let result = if boundary == "open" {
            let context = f.ws.capture_folder_context(None);
            exec(
                &mut f.ws,
                "folders.open",
                json!({"intent":"changed-pick","destination":{"path":"@alias0/2026/"},"alias_expectation":expected(alias),"context":context}),
            )
        } else {
            exec(
                &mut f.ws,
                "find.start",
                json!({"root":"@alias0/2026/","name":"*","alias_expectations":[{"root_index":0,"expectation":expected(alias)}]}),
            )
        };
        let e = result.expect_err("changed destination must refuse");
        assert_eq!(
            json!(e)["kind"]["AliasPath"]["error"]["kind"],
            "stale_resolution"
        );
        assert_eq!(revision, f.store.load().expect("test fixture").revision());
        assert_eq!(before, effects(&mut f.ws));
    }
}

#[test]
fn cached_dynamic_alias_observation_is_metadata_only() {
    let mut f = fixture();
    add(&mut f, folder(template("{env:ROOT}")), None);
    let calendar = Arc::new(FakeLocalCalendar::new(quickthorn_core::LocalDate::new(
        2026, 11, 5,
    )));
    let folders = Arc::new(quickthorn_testkit::FakeKnownFolders::default());
    f.ws.set_local_calendar(calendar.clone());
    f.ws.set_known_folders(folders.clone());
    std::fs::remove_file(f.store.path()).expect("test fixture");
    let q:quickthorn_api::Query=serde_json::from_value(json!({"FolderSearch":{"query":{"text":"@alias0","source":"favorites","offset":0,"len":20,"generation":1}}})).expect("test fixture");
    let result = quickthorn_core::handle_query(
        Some(&mut f.ws),
        &quickthorn_core::build_registry().expect("test fixture"),
        &quickthorn_core::default_keymap().expect("test fixture"),
        q,
    )
    .expect("test fixture");
    let result = json!(result);
    assert_eq!(result["FolderSearch"]["entry"]["kind"], "alias");
    assert_eq!(
        result["FolderSearch"]["entry"]["completions"]["rows"][0]["alias"],
        "alias0"
    );
    assert!(f.env.calls().is_empty());
    assert!(folders.calls().is_empty());
    assert_eq!(calendar.calls(), 0);
}
#[test]
fn complete_dynamic_alias_bound_includes_literal_suffix() {
    let mut f = fixture();
    add(&mut f, folder(template("{env:ROOT}")), None);
    let unit = if cfg!(windows) { 2 } else { 1 };
    let mut base = if cfg!(windows) {
        "C:/activation/one"
    } else {
        "/activation/one"
    }
    .to_owned();
    while (base.len() + 128 + 1) * unit < 32760 {
        base.push('/');
        base.push_str(&"x".repeat(128));
    }
    f.env.set("ROOT", Some(base.into()));
    let e = pick(
        &mut f,
        json!({"path":format!("@alias0/{}", "y".repeat(255))}),
    )
    .expect_err("complete bound");
    assert_eq!(
        json!(e)["kind"]["AliasPath"]["error"]["error"]["cause"],
        "too_long"
    );
}

#[test]
fn transfer_preview_and_confirmation_freshly_compare_same_revision_dynamic_alias() {
    for boundary in ["prepare", "finish", "validation"] {
        let mut f = fixture();
        add(&mut f, folder(template("{env:ROOT}")), None);
        while !f
            .ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("test fixture")
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
        f.ws.select_all().expect("test fixture");
        let draft =
            f.ws.prepare_transfer(quickthorn_api::TransferOperation::Copy)
                .expect("test fixture");
        let alias =
            pick(&mut f, json!({"path":"@alias0/"})).expect("test fixture")["alias"].clone();
        let fence: quickthorn_api::AliasPathExpectation =
            serde_json::from_value(expected(&alias)).expect("test fixture");
        let prepared = f
            .ws
            .prepare_transfer_confirmation(draft.capture, "@alias0/".into(), Some(fence.clone()))
            .expect("test fixture");
        let outcome = prepared.perform();
        f.env.set(
            "ROOT",
            Some(
                if cfg!(windows) {
                    "C:/activation/two"
                } else {
                    "/activation/two"
                }
                .into(),
            ),
        );
        let before = effects(&mut f.ws);
        let error = if boundary == "prepare" {
            f.ws.prepare_transfer_preview(draft.capture, "@alias0/".into(), Some(&fence))
                .err()
                .expect("changed prepare")
        } else if boundary == "validation" {
            f.ws.finish_transfer_validation_checked(outcome)
                .expect_err("changed validation")
        } else {
            f.ws.finish_transfer_confirmation(
                outcome,
                quickthorn_api::TransferInterpretation::Directory,
            )
            .expect_err("changed final commit")
        };
        let quickthorn_core::CoreError::AliasPath(error) = error else {
            panic!("typed alias refusal")
        };
        assert!(matches!(
            *error,
            quickthorn_api::AliasPathError::StaleResolution { .. }
        ));
        assert_eq!(before, effects(&mut f.ws));
    }
}

fn query(ws: &mut Workspace, q: Value) -> Result<Value, quickthorn_api::ApiError> {
    quickthorn_core::handle_query(
        Some(ws),
        &quickthorn_core::build_registry().expect("test fixture"),
        &quickthorn_core::default_keymap().expect("test fixture"),
        serde_json::from_value(q).expect("test fixture"),
    )
    .map(|r| json!(r))
}
#[test]
fn f1_typed_favorite_and_search_results_return_concrete_destinations() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}/{yyyy}")), None);
    for input in [
        json!({"kind":"favorite","id":id}),
        json!({"kind":"target","source":"favorites","target":template("{env:ROOT}/{yyyy}")}),
        json!({"kind":"path","text":"@alias0/"}),
    ] {
        let before = effects(&mut f.ws);
        let r = query(
            &mut f.ws,
            json!({"ResolveTransferDestination":{"query":{"input":input,"generation":1}}}),
        )
        .expect("test fixture");
        assert_eq!(
            r["TransferDestination"]["destination"]["target"],
            local("one/2026")
        );
        assert_eq!(before, effects(&mut f.ws));
    }
    let search = json!({"mode":"destination","source":"favorites","text":"favorite","generation":1,"len":20});
    let native_calls = f.env.calls();
    let before = effects(&mut f.ws);
    let page = query(&mut f.ws, json!({"FolderSearch":{"query":search}})).expect("cached search");
    assert_eq!(
        f.env.calls(),
        native_calls,
        "cached destination rows do not resolve"
    );
    let window = &page["FolderSearch"];
    let row = window["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["favorite_id"] == id)
        .expect("dynamic favorite row");
    let r=query(&mut f.ws,json!({"ResolveTransferDestination":{"query":{"input":{"kind":"search_result","id":row["id"],"query":search,"revision":window["revision"]},"generation":1}}})).expect("selected dynamic search result");
    assert_eq!(
        r["TransferDestination"]["destination"]["target"],
        local("one/2026")
    );
    assert_eq!(before, effects(&mut f.ws));
}
#[test]
fn pair_side_pick_and_errors_are_inert() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}"),"right":local("two")}),
        None,
    );
    let before = effects(&mut f.ws);
    let error = pick(&mut f, json!({"favorite_id":id})).unwrap_err();
    assert!(json!(error)["kind"]["PairSideRequired"].is_object());
    assert!(f.env.calls().is_empty());
    let r = exec(&mut f.ws, "hotlist.go", json!({"id":id,"side":"left"})).expect("test fixture");
    assert_eq!(r["FolderDestination"]["target"], local("one"));
    assert_eq!(before, effects(&mut f.ws));
}
#[test]
fn explicit_frozen_query_resolves_filesystem_pick_with_real_calibrated_counters() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}/docs")), None);
    for pane in [PaneSide::Left, PaneSide::Right] {
        while !f
            .ws
            .column(pane)
            .active()
            .file()
            .expect("test fixture")
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    let before = effects(&mut f.ws);
    let counters = f
        .vfs
        .fault_reports()
        .iter()
        .map(|r| r.calls_seen)
        .collect::<Vec<_>>();
    pick(&mut f, json!({"favorite_id":id})).unwrap_err();
    assert_eq!(
        counters,
        f.vfs
            .fault_reports()
            .iter()
            .map(|r| r.calls_seen)
            .collect::<Vec<_>>()
    );
    let context = f.ws.capture_folder_context(None);
    query(&mut f.ws,json!({"ResolveFavoriteTarget":{"query":{"intent":"pick-fs","generation":1,"context":context,"allow_filesystem":true,"source":{"kind":"favorite","id":id}}}})).expect("test fixture");
    let r = loop {
        let r = query(
            &mut f.ws,
            json!({"FavoriteTargetResolution":{"intent":"pick-fs","generation":1}}),
        )
        .expect("test fixture");
        if r["FavoriteTargetResolution"]["status"] != "pending" {
            break r;
        }
        std::thread::yield_now();
    };
    assert_eq!(
        r["FavoriteTargetResolution"]["outcome"]["destination"]["target"],
        local("source/docs")
    );
    let after = f
        .vfs
        .fault_reports()
        .iter()
        .map(|r| r.calls_seen)
        .collect::<Vec<_>>();
    assert!(
        after.iter().zip(&counters).any(|(a, b)| a > b),
        "calibrated provider counter sees explicit work"
    );
    assert_eq!(before, effects(&mut f.ws));
}
fn native_child() -> std::ffi::OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'n', 255])
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[110, 0xd800])
    }
}
#[test]
fn retained_native_child_rebases_on_same_revision_dynamic_base_and_retries_exact_identity() {
    use quickthorn_vfs::VfsProvider;
    let mut f = fixture();
    add(&mut f, folder(template("{env:ROOT}")), None);
    let mut a = path("one");
    a.push(native_child().into());
    f.vfs.mkdir(&a).expect("test fixture");
    let mut b = path("two");
    b.push(native_child().into());
    f.vfs.mkdir(&b).expect("test fixture");
    let context = f.ws.capture_folder_context(None);
    exec(&mut f.ws,"folders.complete",json!({"intent":"native-pick","generation":1,"text":"@alias0/n","context":context,"len":20})).expect("test fixture");
    let page = loop {
        let page =
            f.ws.folder_completion_window("native-pick", 1)
                .expect("test fixture");
        if page.status != quickthorn_api::FolderWorkStatus::Pending {
            break page;
        }
        std::thread::yield_now();
    };
    let row = page
        .rows
        .iter()
        .find(|r| r.destination.target == favorite_local_target(&a))
        .expect("test fixture");
    let alias = json!(row.destination.alias.as_ref().expect("test fixture"));
    f.env.set(
        "ROOT",
        Some(
            if cfg!(windows) {
                "C:/activation/two"
            } else {
                "/activation/two"
            }
            .into(),
        ),
    );
    let before = effects(&mut f.ws);
    let e=exec(&mut f.ws,"folders.open",json!({"intent":"native-old","context":context,"destination":{"target":alias["target"]},"alias_expectation":expected(&alias)})).unwrap_err();
    let e = json!(e);
    let current = &e["kind"]["AliasPath"]["error"]["current"]["resolution"];
    assert_eq!(current["target"], json!(favorite_local_target(&b)));
    assert_eq!(before, effects(&mut f.ws));
    let r=exec(&mut f.ws,"folders.open",json!({"intent":"native-new","context":context,"destination":{"target":current["target"]},"alias_expectation":expected(current)})).expect("test fixture");
    let intent = r["FolderOpen"]["intent"].as_str().expect("test fixture");
    let r =
        f.ws.wait_folder_open(intent, std::time::Duration::from_secs(10))
            .expect("test fixture");
    assert_eq!(r.status, quickthorn_api::FolderWorkStatus::Opened);
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("test fixture")
            .path(),
        &b
    );
}

#[test]
fn remote_date_pick_retains_saved_identity_without_connection_admission() {
    let mut f = fixture();
    let store = quickthorn_core::ConnectionStore::at(f._dir.path().join("connections.toml"));
    let connection = store
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "offline".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "invalid.example".into(),
            port: 22,
            username: "user".into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("test fixture");
    f.ws.set_connection_store(store);
    let id = add(
        &mut f,
        folder(
            json!({"kind":"remote_template","connection_id":connection.id,"template":"logs/{yyyy-mm-dd}"}),
        ),
        None,
    );
    let before = effects(&mut f.ws);
    let attempts = f.ws.connection_attempts().generation();
    let r = pick(&mut f, json!({"favorite_id":id})).expect("test fixture");
    assert_eq!(
        r["target"],
        json!({"kind":"saved_connection","connection_id":connection.id,"relative_path":"logs/2026-11-05"})
    );
    assert_eq!(before, effects(&mut f.ws));
    assert_eq!(attempts, f.ws.connection_attempts().generation());
    assert!(f.ws.connection_attempts().pending().is_empty());
    assert!(f.env.calls().is_empty());
}
#[test]
fn dynamic_alias_native_base_and_typed_errors_are_lossless() {
    let mut f = fixture();
    add(&mut f, folder(template("{env:ROOT}")), None);
    let mut native = std::ffi::OsString::from(if cfg!(windows) {
        "C:/activation/"
    } else {
        "/activation/"
    });
    native.push(native_child());
    f.env.set("ROOT", Some(native.clone()));
    let r = pick(&mut f, json!({"path":"@alias0/child"})).expect("test fixture");
    let mut expected_path =
        quickthorn_vfs::VPath::from_os_path(std::path::Path::new(&native)).expect("test fixture");
    expected_path.push("child".into());
    assert_eq!(r["target"], json!(favorite_local_target(&expected_path)));
    for (value, kind) in [
        (None, "undefined_variable"),
        (Some(std::ffi::OsString::new()), "empty_variable"),
        (Some("relative".into()), "invalid_resolved_path"),
    ] {
        f.env.set("ROOT", value);
        let before = effects(&mut f.ws);
        let e = pick(&mut f, json!({"path":"@alias0/child"})).unwrap_err();
        assert_eq!(
            json!(e)["kind"]["AliasPath"]["error"]["error"]["kind"],
            kind
        );
        assert_eq!(before, effects(&mut f.ws));
    }
}

fn effects(ws: &mut Workspace) -> Value {
    let tabs = [PaneSide::Left, PaneSide::Right]
        .into_iter()
        .flat_map(|p| {
            ws.column(p).tabs().iter().map(|t| {
                let mut selection = t
                    .file()
                    .expect("test fixture")
                    .selection()
                    .iter()
                    .map(|id| format!("{id:?}"))
                    .collect::<Vec<_>>();
                selection.sort();
                json!({"tab":t.id(),"selection":selection,"history":format!("{:?}",t.history())})
            })
        })
        .collect::<Vec<_>>();
    let session = ws.session_snapshot();
    let workspace = query(ws, json!("Workspace")).expect("test fixture");
    let jobs = query(ws, json!("Jobs")).expect("test fixture");
    let suggestions =
        query(ws, json!({"FolderSuggestions":{"offset":0,"len":50}})).expect("test fixture");
    json!({"session":format!("{session:?}"),"workspace":workspace,"tabs":tabs,"jobs":jobs,"suggestions":suggestions})
}

#[test]
fn host_preparation_refuses_incompatible_side_before_native_work() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}"),"right":local("two")}),
        None,
    );
    let c:Command=serde_json::from_value(json!({"Execute":{"id":"hotlist.go","args":{"id":id,"side":"left","expected":local("one")}}})).expect("test fixture");
    let before = effects(&mut f.ws);
    let result = f.ws.prepare_pick_command(&c).and_then(|p| {
        let outcome = p.map(|p| p.perform());
        f.ws.finish_pick(outcome, |ws| {
            quickthorn_core::handle_command(
                ws,
                &quickthorn_core::build_registry().expect("test fixture"),
                c,
            )
        })
    });
    assert!(result.is_err() || result.is_ok_and(|r| r.is_err()));
    assert!(f.env.calls().is_empty(), "invalid side must not resolve");
    assert_eq!(before, effects(&mut f.ws));
}

#[test]
fn known_folder_pick_uses_retained_service_without_probing_or_presets() {
    let mut f = fixture();
    let folders = Arc::new(quickthorn_testkit::FakeKnownFolders::default());
    folders.set(
        quickthorn_core::NativeKnownFolder::Documents,
        Ok(std::path::PathBuf::from(if cfg!(windows) {
            "C:/activation/one"
        } else {
            "/activation/one"
        })),
    );
    f.ws.set_known_folders(folders.clone());
    let id = add(&mut f, folder(template("{documents}/{yyyy}")), None);
    let before = effects(&mut f.ws);
    let calls = f
        .vfs
        .fault_reports()
        .iter()
        .map(|r| r.calls_seen)
        .collect::<Vec<_>>();
    let r = pick(&mut f, json!({"favorite_id":id})).expect("test fixture");
    assert_eq!(r["target"], local("one/2026"));
    assert_eq!(
        folders.calls(),
        vec![quickthorn_core::NativeKnownFolder::Documents]
    );
    assert_eq!(before, effects(&mut f.ws));
    assert_eq!(
        calls,
        f.vfs
            .fault_reports()
            .iter()
            .map(|r| r.calls_seen)
            .collect::<Vec<_>>()
    );
}
#[test]
fn unchanged_alias_revision_never_hides_client_date_change_at_commit_boundaries() {
    for boundary in ["open", "find", "transfer"] {
        let mut f = fixture();
        let calendar = Arc::new(FakeLocalCalendar::new(quickthorn_core::LocalDate::new(
            2026, 11, 5,
        )));
        f.ws.set_local_calendar(calendar.clone());
        add(&mut f, folder(template("{env:ROOT}/{yyyy}")), None);
        let r = pick(&mut f, json!({"path":"@alias0/"})).expect("test fixture");
        let alias = &r["alias"];
        let revision = f.ws.hotlist().revision();
        let context = f.ws.capture_folder_context(None);
        let draft =
            f.ws.prepare_transfer(quickthorn_api::TransferOperation::Copy)
                .expect("test fixture");
        calendar.set(quickthorn_core::LocalDate::new(2027, 1, 1));
        let before = effects(&mut f.ws);
        let error = if boundary == "open" {
            exec(&mut f.ws,"folders.open",json!({"intent":"date-open","context":context,"destination":{"target":alias["target"]},"alias_expectation":expected(alias)})).unwrap_err()
        } else if boundary == "find" {
            exec(&mut f.ws,"find.start",json!({"root":"@alias0/","name":"*","alias_expectations":[{"root_index":0,"expectation":expected(alias)}]})).unwrap_err()
        } else {
            let fence = serde_json::from_value(expected(alias)).expect("test fixture");
            f.ws.prepare_transfer_confirmation(draft.capture, "@alias0/".into(), Some(fence))
                .err()
                .expect("test fixture")
                .into()
        };
        let error = json!(error);
        let current = &error["kind"]["AliasPath"]["error"]["current"]["resolution"];
        assert_eq!(current["target"], local("one/2027"));
        assert_eq!(current["store_revision"], revision);
        assert_eq!(before, effects(&mut f.ws));
    }
}

#[test]
fn host_preparation_checks_destination_shape_before_native_inputs() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let c:Command=serde_json::from_value(json!({"Execute":{"id":"folders.resolve","args":{"favorite_id":id,"target":template("{env:ROOT}")}}})).expect("test fixture");
    let result = f.ws.prepare_pick_command(&c).and_then(|p| {
        let outcome = p.map(|p| p.perform());
        f.ws.finish_pick(outcome, |ws| {
            quickthorn_core::handle_command(
                ws,
                &quickthorn_core::build_registry().expect("test fixture"),
                c,
            )
        })
    });
    assert!(result.is_err() || result.is_ok_and(|r| r.is_err()));
    assert!(
        f.env.calls().is_empty(),
        "invalid destination shape must precede native inputs"
    );
}

#[test]
fn alias_open_uses_the_freshly_checked_destination_without_a_second_native_snapshot() {
    struct Flip(std::sync::atomic::AtomicUsize);
    impl quickthorn_core::EnvLookup for Flip {
        fn var_os(&self, _: &str) -> Option<std::ffi::OsString> {
            let first = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            Some(
                match (cfg!(windows), first) {
                    (true, true) => "C:/activation/one",
                    (true, false) => "C:/activation/two",
                    (false, true) => "/activation/one",
                    (false, false) => "/activation/two",
                }
                .into(),
            )
        }
    }
    let mut f = fixture();
    add(&mut f, folder(template("{env:ROOT}")), None);
    let preview = pick(&mut f, json!({"path":"@alias0/"})).expect("preview");
    let flip = Arc::new(Flip(std::sync::atomic::AtomicUsize::new(0)));
    f.ws.set_env_lookup(flip.clone());
    let context = f.ws.capture_folder_context(None);
    let r=exec(&mut f.ws,"folders.open",json!({"intent":"one-snapshot","context":context,"destination":{"path":"@alias0/"},"alias_expectation":expected(&preview["alias"])})).expect("open acceptance");
    let intent = r["FolderOpen"]["intent"].as_str().expect("intent");
    f.ws.wait_folder_open(intent, std::time::Duration::from_secs(10))
        .expect("opened");
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("one")
    );
    assert_eq!(
        flip.0.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "commit owns one native snapshot"
    );
}

#[test]
fn dynamic_alias_native_bound_uses_path_bytes_not_serialized_identity_size() {
    let mut f = fixture();
    add(&mut f, folder(template("{env:ROOT}")), None);
    let unit = if cfg!(windows) { 2 } else { 1 };
    let mut native = std::ffi::OsString::from(if cfg!(windows) { "C:/" } else { "/" });
    let mut bytes = if cfg!(windows) { 3 * unit } else { unit };
    let suffix = "child";
    let base_bound = 32768 - (suffix.len() + 1) * unit;
    while bytes + 3 * unit < base_bound {
        native.push(native_child());
        native.push("/");
        bytes += 3 * unit;
    }
    native.push("x".repeat((base_bound - bytes) / unit));
    let mut target = VPath::from_os_path(std::path::Path::new(&native)).expect("native base");
    target.push(suffix.into());
    f.env.set("ROOT", Some(native));
    let r = pick(&mut f, json!({"path":format!("@alias0/{suffix}")}))
        .expect("valid complete native path at bound");
    assert_eq!(r["target"], json!(favorite_local_target(&target)));
}

fn explicit_ref(f: &mut Fx, id: &str, intent: &str, current: Option<Value>) -> Value {
    let context = f.ws.capture_folder_context(None);
    query(&mut f.ws,json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"favorite","id":id},"context":context,"intent":intent,"generation":1,"allow_filesystem":true,"current_folder":current}}})).expect("begin explicit reference");
    loop {
        let r = query(
            &mut f.ws,
            json!({"FavoriteTargetResolution":{"intent":intent,"generation":1}}),
        )
        .expect("reference status");
        if r["FavoriteTargetResolution"]["status"] != "pending" {
            assert_eq!(
                r["FavoriteTargetResolution"]["outcome"]["kind"], "resolved",
                "{r}"
            );
            break;
        }
        std::thread::yield_now();
    }
    json!({"intent":intent,"generation":1})
}
fn prepared_exec(
    ws: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Value, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute":{"id":id,"args":args}})).expect("command");
    let prepared = ws
        .prepare_pick_command(&command)
        .map_err(quickthorn_api::ApiError::from)?;
    let outcome = prepared.map(|p| p.perform());
    ws.finish_pick(outcome, |ws| {
        quickthorn_core::handle_command(
            ws,
            &quickthorn_core::build_registry().expect("registry"),
            command,
        )
    })
    .map_err(quickthorn_api::ApiError::from)?
    .map(|r| json!(r))
}
fn counts(f: &Fx) -> Vec<u64> {
    f.vfs.fault_reports().iter().map(|r| r.calls_seen).collect()
}
#[test]
fn fs_reference_preview_composes_literal_suffix_without_repeating_base_work() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}/{newest:*}")), None);
    let before = effects(&mut f.ws);
    let initial = counts(&f);
    let reference = explicit_ref(&mut f, &id, "reference-newest", None);
    let traversed = counts(&f);
    assert_ne!(initial, traversed, "calibrated traversal");
    let r = pick(
        &mut f,
        json!({"path":"@alias0/{yyyy}/@literal","dynamic_resolution":reference}),
    )
    .expect("reference composition");
    assert_eq!(r["target"], local("one/2026/{yyyy}/@literal"));
    assert_eq!(r["alias"]["dynamic_resolution"], reference);
    let via_id = pick(
        &mut f,
        json!({"favorite_id":id,"dynamic_resolution":reference}),
    )
    .expect("retained favorite base");
    assert_eq!(via_id["target"], local("one/2026"));
    let f1=query(&mut f.ws,json!({"ResolveTransferDestination":{"query":{"input":{"kind":"path","text":"@alias0/{yyyy}/@literal","dynamic_resolution":reference},"generation":1}}})).expect("F1 reference preview");
    assert_eq!(
        f1["TransferDestination"]["destination"]["target"],
        r["target"]
    );
    assert_eq!(
        f1["TransferDestination"]["alias"]["dynamic_resolution"],
        reference
    );
    assert_eq!(counts(&f), traversed);
    assert_eq!(before, effects(&mut f.ws));
}
#[test]
fn fs_reference_commit_freshly_rechecks_newest_and_uses_one_checked_snapshot() {
    use quickthorn_vfs::VfsProvider;
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}/{newest:*}")), None);
    let reference = explicit_ref(&mut f, &id, "reference-commit", None);
    let r = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    )
    .expect("compose");
    let mut fence = expected(&r["alias"]);
    fence["dynamic_resolution"] = reference.clone();
    let context = f.ws.capture_folder_context(None);
    let before = effects(&mut f.ws);
    f.vfs.mkdir(&path("one/zz-new")).expect("new candidate");
    let e=prepared_exec(&mut f.ws,"folders.open",json!({"intent":"commit-newest","context":context,"destination":{"path":"@alias0/"},"alias_expectation":fence})).expect_err("changed newest");
    let e = json!(e);
    let fresh = &e["kind"]["AliasPath"]["error"]["current"]["resolution"];
    assert_eq!(fresh["target"], local("one/zz-new"));
    assert_eq!(fresh["dynamic_resolution"], reference);
    assert_eq!(before, effects(&mut f.ws));
    let mut fence = expected(fresh);
    fence["dynamic_resolution"] = reference.clone();
    let r=prepared_exec(&mut f.ws,"folders.open",json!({"intent":"commit-fresh-newest","context":context,"destination":{"target":fresh["target"]},"alias_expectation":fence})).expect("fresh commit");
    f.ws.wait_folder_open(
        r["FolderOpen"]["intent"].as_str().expect("intent"),
        std::time::Duration::from_secs(10),
    )
    .expect("opened");
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("one/zz-new")
    );
}
#[test]
fn repo_reference_retains_original_explicit_start_after_focus_changes() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}/docs")), None);
    let reference = explicit_ref(&mut f, &id, "reference-repo", Some(local("source")));
    f.ws.set_active_side(PaneSide::Right);
    let r = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    )
    .expect("compose repo");
    assert_eq!(r["target"], local("source/docs"));
    let mut fence = expected(&r["alias"]);
    fence["dynamic_resolution"] = reference.clone();
    let context = f.ws.capture_folder_context(None);
    let r=prepared_exec(&mut f.ws,"folders.open",json!({"intent":"repo-original","context":context,"destination":{"path":"@alias0/"},"alias_expectation":fence})).expect("commit original repo");
    f.ws.wait_folder_open(
        r["FolderOpen"]["intent"].as_str().expect("intent"),
        std::time::Duration::from_secs(10),
    )
    .expect("opened");
    assert_eq!(
        f.ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("source/docs")
    );
}

#[test]
fn reference_rejects_wrong_identity_expiry_and_stale_original_capture_without_new_work() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}")), None);
    let other = add(&mut f, folder(template("{repo}")), None);
    let reference = explicit_ref(&mut f, &id, "identity-ref", None);
    let done = counts(&f);
    for (text, r) in [
        ("@alias1/", reference.clone()),
        ("@alias0/", json!({"intent":"absent-ref","generation":1})),
        ("@alias0/", json!({"intent":"identity-ref","generation":0})),
    ] {
        pick(&mut f, json!({"path":text,"dynamic_resolution":r}))
            .expect_err("not an authorizing reference");
        assert_eq!(counts(&f), done);
    }
    let mut record = f
        .store
        .load()
        .expect("load")
        .get_id(&other)
        .expect("record")
        .clone();
    record.name = "unrelated label".into();
    f.store
        .mutate(None, FavoriteMutation::Edit { record })
        .expect("unrelated edit");
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    let r = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    )
    .expect("unrelated store edit allowed");
    assert_eq!(r["target"], local("source"));
    f.ws.navigate(PaneSide::Left, path("two"))
        .expect("change original capture");
    pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    )
    .expect_err("original capture stale");
}
#[test]
fn filesystem_reference_completion_retains_native_child_and_never_retraverses_base() {
    use quickthorn_vfs::VfsProvider;
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}/docs")), None);
    let mut child = path("source/docs");
    child.push(native_child().into());
    f.vfs.mkdir(&child).expect("native child");
    let reference = explicit_ref(&mut f, &id, "completion-ref", None);
    let context = f.ws.capture_folder_context(None);
    let meta = f.vfs.fault_reports()[1].calls_seen;
    for generation in 1..=2 {
        exec(&mut f.ws,"folders.complete",json!({"intent":"ref-children","generation":generation,"text":"@alias0/n","context":context,"len":20,"dynamic_resolution":reference})).expect("completion");
        let page = loop {
            let p =
                f.ws.folder_completion_window("ref-children", generation)
                    .expect("page");
            if p.status != quickthorn_api::FolderWorkStatus::Pending {
                break p;
            }
            std::thread::yield_now();
        };
        let alias = page
            .rows
            .iter()
            .find(|r| r.destination.target == favorite_local_target(&child))
            .expect("native child row")
            .destination
            .alias
            .as_ref()
            .expect("alias");
        assert_eq!(json!(alias)["dynamic_resolution"], reference);
        assert_eq!(
            f.vfs.fault_reports()[1].calls_seen,
            meta,
            "repo base not traversed again"
        );
        if generation == 2 {
            let a = json!(alias);
            let mut fence = expected(&a);
            fence["dynamic_resolution"] = reference.clone();
            let r=prepared_exec(&mut f.ws,"folders.open",json!({"intent":"native-ref-open","context":context,"destination":{"target":a["target"]},"alias_expectation":fence})).expect("commit native child");
            f.ws.wait_folder_open(
                r["FolderOpen"]["intent"].as_str().expect("intent"),
                std::time::Duration::from_secs(10),
            )
            .expect("opened");
            assert_eq!(
                f.ws.column(PaneSide::Left)
                    .active()
                    .file()
                    .expect("file")
                    .path(),
                &child
            );
        }
    }
}
#[test]
fn distinct_repo_references_in_one_find_keep_their_original_starts() {
    use quickthorn_vfs::VfsProvider;
    let mut f = fixture();
    f.vfs
        .mkdir(&path("other/.git"))
        .expect("second repo marker");
    let id = add(&mut f, folder(template("{repo}")), None);
    let a = explicit_ref(&mut f, &id, "repo-a", Some(local("source")));
    let b = explicit_ref(&mut f, &id, "repo-b", Some(local("other")));
    let mut fences = Vec::new();
    for (index, reference) in [a, b].into_iter().enumerate() {
        let r = pick(
            &mut f,
            json!({"path":"@alias0/","dynamic_resolution":reference}),
        )
        .expect("compose root");
        let mut fence = expected(&r["alias"]);
        fence["dynamic_resolution"] = reference.clone();
        fences.push(json!({"root_index":index,"expectation":fence}));
    }
    prepared_exec(&mut f.ws,"find.start",json!({"roots":[{"path":"@alias0/"},{"path":"@alias0/"}],"name":"file","alias_expectations":fences})).expect("mixed original repo starts");
    while !f.ws.find_session().expect("find").is_complete() {
        std::thread::yield_now();
    }
    let found = query(&mut f.ws, json!({"Find":{"offset":0,"len":20}})).expect("results");
    assert_eq!(
        found["Find"]["query"]["roots"],
        json!([
            // indexed-name-search: each root also records how it was searched.
            {"path":{"text":path("source").display(),"truncated":false},"source":{"kind":"walk"},"fallback_reason":"no_backend"},
            {"path":{"text":path("other").display(),"truncated":false},"source":{"kind":"walk"},"fallback_reason":"no_backend"}
        ])
    );
    let rows = found["Find"]["window"]["rows"]
        .as_array()
        .expect("hit rows");
    for hit in ["source/file", "other/file"] {
        assert!(
            rows.iter().any(|r| r["name"] == path(hit).display()),
            "actual file hit {hit}: {found}"
        );
    }
}

#[test]
fn filesystem_reference_commit_cancel_owns_public_open_intent_and_refuses_late_handoff() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}")), None);
    let reference = explicit_ref(&mut f, &id, "cancel-reference", None);
    let r = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    )
    .expect("compose");
    let mut fence = expected(&r["alias"]);
    fence["dynamic_resolution"] = reference.clone();
    let command:Command=serde_json::from_value(json!({"Execute":{"id":"folders.open","args":{"intent":"cancel-commit","context":f.ws.capture_folder_context(None),"destination":{"path":"@alias0/"},"alias_expectation":fence}}})).expect("command");
    let before = effects(&mut f.ws);
    let prepared =
        f.ws.prepare_pick_command(&command)
            .expect("prepare")
            .expect("native work");
    exec(
        &mut f.ws,
        "folders.cancel",
        json!({"intent":"cancel-commit"}),
    )
    .expect("cancel public intent");
    let outcome = prepared.perform();
    let e =
        f.ws.finish_pick(Some(outcome), |_| panic!("cancelled work cannot hand off"))
            .expect_err("late work refused");
    assert_eq!(
        json!(quickthorn_api::ApiError::from(e))["kind"]["DynamicTarget"]["error"]["kind"],
        "cancelled"
    );
    assert_eq!(before, effects(&mut f.ws));
}
#[test]
fn stale_transfer_selection_refuses_reference_work_before_native_resolution() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}/docs")), None);
    let reference = explicit_ref(&mut f, &id, "transfer-capture-ref", None);
    let r = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    )
    .expect("compose");
    let mut fence = expected(&r["alias"]);
    fence["dynamic_resolution"] = reference.clone();
    let draft =
        f.ws.prepare_transfer(quickthorn_api::TransferOperation::Copy)
            .expect("capture transfer");
    f.ws.clear_selection().expect("change chosen set");
    let count = counts(&f);
    let before = effects(&mut f.ws);
    let result = f.ws.prepare_transfer_confirmation(
        draft.capture,
        "@alias0/".into(),
        Some(serde_json::from_value(fence).expect("expectation")),
    );
    assert!(
        result.is_err(),
        "stale operation capture must be rejected before base traversal"
    );
    assert_eq!(counts(&f), count);
    assert_eq!(before, effects(&mut f.ws));
}

fn terminal(f: &mut Fx, intent: &str, generation: u64) -> Value {
    loop {
        let r = query(
            &mut f.ws,
            json!({"FavoriteTargetResolution":{"intent":intent,"generation":generation}}),
        )
        .expect("status");
        let r = r["FavoriteTargetResolution"].clone();
        if r["status"] != "pending" {
            return r;
        }
        std::thread::yield_now();
    }
}
fn begin_source(f: &mut Fx, source: Value, intent: &str, generation: u64, allow: bool) -> Value {
    let context = f.ws.capture_folder_context(None);
    query(&mut f.ws,json!({"ResolveFavoriteTarget":{"query":{"source":source,"context":context,"intent":intent,"generation":generation,"allow_filesystem":allow}}})).expect("begin");
    json!({"intent":intent,"generation":generation})
}
#[test]
fn references_reject_draft_pair_failed_unpermitted_superseded_and_evicted_results() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}")), None);
    let pair = add(
        &mut f,
        json!({"kind":"pair","left":template("{repo}"),"right":local("two")}),
        None,
    );
    for (source, intent, allow) in [
        (
            json!({"kind":"draft","target":template("{repo}")}),
            "draft-ref",
            true,
        ),
        (
            json!({"kind":"favorite","id":pair,"side":"left"}),
            "pair-ref",
            true,
        ),
        (json!({"kind":"favorite","id":id}), "unpermitted-ref", false),
    ] {
        let r = begin_source(&mut f, source, intent, 1, allow);
        let _ = terminal(&mut f, intent, 1);
        let count = counts(&f);
        let e = pick(&mut f, json!({"path":"@alias0/","dynamic_resolution":r}))
            .expect_err("invalid authorizer");
        assert_eq!(json!(e)["kind"], "InvalidArguments");
        assert_eq!(count, counts(&f));
    }
    let missing = add(&mut f, folder(template("{env:MISSING}/{newest:*}")), None);
    let r = begin_source(
        &mut f,
        json!({"kind":"favorite","id":missing}),
        "failed-ref",
        1,
        true,
    );
    assert_eq!(
        terminal(&mut f, "failed-ref", 1)["outcome"]["kind"],
        "error"
    );
    pick(&mut f, json!({"path":"@alias2/","dynamic_resolution":r})).expect_err("failed result");
    let old = explicit_ref(&mut f, &id, "superseded-ref", None);
    begin_source(
        &mut f,
        json!({"kind":"favorite","id":id}),
        "superseded-ref",
        2,
        true,
    );
    terminal(&mut f, "superseded-ref", 2);
    let e = pick(&mut f, json!({"path":"@alias0/","dynamic_resolution":old}))
        .expect_err("superseded exact generation");
    assert_eq!(
        json!(e)["kind"]["DynamicTarget"]["error"]["kind"],
        "cancelled"
    );
    let oldest = explicit_ref(&mut f, &id, "evicted-ref", None);
    for n in 0..32 {
        let intent = format!("bounded-{n}");
        let _ = explicit_ref(&mut f, &id, &intent, None);
    }
    let count = counts(&f);
    let e = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":oldest}),
    )
    .expect_err("exact result evicted");
    assert_eq!(
        json!(e)["kind"]["DynamicTarget"]["error"]["kind"],
        "resolution_expired"
    );
    assert_eq!(count, counts(&f));
}
#[test]
fn pending_and_cancelled_references_never_authorize_and_late_worker_stays_cancelled() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}")), None);
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::Metadata);
    f.vfs.schedule(rule.on_path(&path("source/.git")));
    let r = begin_source(
        &mut f,
        json!({"kind":"favorite","id":id}),
        "pending-ref",
        1,
        true,
    );
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(10)));
    let count = counts(&f);
    let before = effects(&mut f.ws);
    pick(&mut f, json!({"path":"@alias0/","dynamic_resolution":r})).expect_err("pending");
    exec(&mut f.ws, "folders.cancel", json!({"intent":"pending-ref"})).expect("cancel");
    let e = pick(&mut f, json!({"path":"@alias0/","dynamic_resolution":r})).expect_err("cancelled");
    assert_eq!(
        json!(e)["kind"]["DynamicTarget"]["error"]["kind"],
        "cancelled"
    );
    assert_eq!(count, counts(&f));
    gate.release();
    assert_eq!(terminal(&mut f, "pending-ref", 1)["status"], "cancelled");
    assert_eq!(before, effects(&mut f.ws));
}
#[test]
fn filesystem_reference_changed_base_is_refused_at_every_transfer_and_find_boundary() {
    use quickthorn_vfs::VfsProvider;
    for boundary in ["preview", "validation", "confirmation", "find"] {
        let mut f = fixture();
        let id = add(&mut f, folder(template("{env:ROOT}/{newest:*}")), None);
        let reference = explicit_ref(&mut f, &id, "boundary-ref", None);
        let r = pick(
            &mut f,
            json!({"path":"@alias0/","dynamic_resolution":reference}),
        )
        .expect("compose");
        let mut fence = expected(&r["alias"]);
        fence["dynamic_resolution"] = reference.clone();
        let fence: quickthorn_api::AliasPathExpectation =
            serde_json::from_value(fence).expect("fence");
        let draft =
            f.ws.prepare_transfer(quickthorn_api::TransferOperation::Copy)
                .expect("capture");
        let outcome = f
            .ws
            .prepare_transfer_confirmation(draft.capture, "@alias0/".into(), Some(fence.clone()))
            .expect("prepare")
            .perform();
        f.vfs.mkdir(&path("one/zz-new")).expect("new candidate");
        let before = effects(&mut f.ws);
        let error=match boundary {
            "preview"=>f.ws.prepare_transfer_preview(draft.capture,"@alias0/".into(),Some(&fence)).err().expect("changed preview").into(),
            "validation"=>f.ws.finish_transfer_validation_checked(outcome).expect_err("changed validation").into(),
            "confirmation"=>f.ws.finish_transfer_confirmation(outcome,quickthorn_api::TransferInterpretation::Directory).expect_err("changed confirmation").into(),
            _=>prepared_exec(&mut f.ws,"find.start",json!({"root":"@alias0/","name":"file","alias_expectations":[{"root_index":0,"expectation":fence}]})).expect_err("changed Find root")
        };
        let e = json!(error);
        assert_eq!(
            e["kind"]["AliasPath"]["error"]["kind"], "stale_resolution",
            "{e}"
        );
        assert_eq!(
            e["kind"]["AliasPath"]["error"]["current"]["resolution"]["target"],
            local("one/zz-new")
        );
        assert_eq!(before, effects(&mut f.ws));
        assert!(
            f.ws.find_session().is_none(),
            "refused Find creates no session"
        );
    }
}
#[test]
fn filesystem_reference_preserves_fresh_provider_error_and_operation_context() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}")), None);
    let reference = explicit_ref(&mut f, &id, "vfs-ref", None);
    let r = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    )
    .expect("compose");
    let mut fence = expected(&r["alias"]);
    fence["dynamic_resolution"] = reference.clone();
    let context = f.ws.capture_folder_context(None);
    let before = effects(&mut f.ws);
    f.vfs.schedule(
        quickthorn_testkit::FaultRule::fail(
            quickthorn_testkit::OpKind::Metadata,
            quickthorn_vfs::VfsError::Io {
                message: format!(
                    "controlled access refusal {}",
                    path("source/.git").display()
                ),
            },
        )
        .on_path(&path("source/.git")),
    );
    let e=prepared_exec(&mut f.ws,"folders.open",json!({"intent":"vfs-open","context":context,"destination":{"path":"@alias0/"},"alias_expectation":fence})).expect_err("provider failure");
    assert_eq!(json!(e)["kind"], "Vfs");
    assert_eq!(before, effects(&mut f.ws));
    // Distinct operation capture is validated before the reference's fresh work.
    f.ws.set_active_side(PaneSide::Right);
    let operation = f.ws.capture_folder_context(None);
    f.ws.navigate(PaneSide::Right, path("two"))
        .expect("invalidate operation only");
    while !f
        .ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    let count = counts(&f);
    prepared_exec(&mut f.ws,"folders.open",json!({"intent":"stale-operation","context":operation,"destination":{"path":"@alias0/"},"alias_expectation":fence})).expect_err("operation capture stale");
    assert_eq!(count, counts(&f));
}

#[test]
fn reference_native_child_rebases_on_fresh_filesystem_base_then_retries_losslessly() {
    use quickthorn_vfs::VfsProvider;
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}/{newest:*}")), None);
    let mut old = path("one/2026");
    old.push(native_child().into());
    f.vfs.mkdir(&old).expect("old child");
    let mut new = path("two/2026");
    new.push(native_child().into());
    f.vfs.mkdir(&new).expect("new child");
    let reference = explicit_ref(&mut f, &id, "native-rebase-ref", None);
    let context = f.ws.capture_folder_context(None);
    exec(&mut f.ws,"folders.complete",json!({"intent":"native-rebase-children","generation":1,"text":"@alias0/n","context":context,"len":20,"dynamic_resolution":reference})).expect("children");
    let page = loop {
        let p =
            f.ws.folder_completion_window("native-rebase-children", 1)
                .expect("page");
        if p.status != quickthorn_api::FolderWorkStatus::Pending {
            break p;
        }
        std::thread::yield_now();
    };
    let row = page
        .rows
        .iter()
        .find(|r| r.destination.target == favorite_local_target(&old))
        .expect("native row");
    let alias = json!(row.destination.alias.as_ref().expect("alias"));
    let mut fence = expected(&alias);
    fence["dynamic_resolution"] = reference.clone();
    f.env.set(
        "ROOT",
        Some(
            std::path::PathBuf::from(if cfg!(windows) {
                "C:/activation/two"
            } else {
                "/activation/two"
            })
            .into_os_string(),
        ),
    );
    let before = effects(&mut f.ws);
    let e=prepared_exec(&mut f.ws,"folders.open",json!({"intent":"native-stale","context":context,"destination":{"target":alias["target"]},"alias_expectation":fence})).expect_err("fresh base changed");
    let e = json!(e);
    let fresh = &e["kind"]["AliasPath"]["error"]["current"]["resolution"];
    assert_eq!(fresh["target"], json!(favorite_local_target(&new)));
    assert_eq!(fresh["dynamic_resolution"], reference);
    assert_eq!(before, effects(&mut f.ws));
    let mut fence = expected(fresh);
    fence["dynamic_resolution"] = reference.clone();
    let r=prepared_exec(&mut f.ws,"folders.open",json!({"intent":"native-retry","context":context,"destination":{"target":fresh["target"]},"alias_expectation":fence})).expect("retry exact native child");
    f.ws.wait_folder_open(
        r["FolderOpen"]["intent"].as_str().expect("intent"),
        std::time::Duration::from_secs(10),
    )
    .expect("opened");
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &new
    );
}
#[test]
fn reference_fresh_picks_share_eight_physical_permits_and_cancel_does_not_reclaim_early() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}")), None);
    let reference = explicit_ref(&mut f, &id, "permit-ref", None);
    let r = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    )
    .expect("compose");
    let mut fence = expected(&r["alias"]);
    fence["dynamic_resolution"] = reference.clone();
    let context = f.ws.capture_folder_context(None);
    let mut prepared = Vec::new();
    for index in 0..8 {
        let c:Command=serde_json::from_value(json!({"Execute":{"id":"folders.open","args":{"intent":format!("permit-{index}"),"context":context,"destination":{"path":"@alias0/"},"alias_expectation":fence}}})).expect("command");
        prepared.push(
            f.ws.prepare_pick_command(&c)
                .expect("shared admit")
                .expect("native work"),
        );
    }
    let c:Command=serde_json::from_value(json!({"Execute":{"id":"folders.open","args":{"intent":"permit-ninth","context":context,"destination":{"path":"@alias0/"},"alias_expectation":fence}}})).expect("command");
    assert!(
        f.ws.prepare_pick_command(&c).is_err(),
        "ninth native worker must be busy"
    );
    exec(&mut f.ws, "folders.cancel", json!({"intent":"permit-0"})).expect("cancel");
    assert!(
        f.ws.prepare_pick_command(&c).is_err(),
        "cancelled work still owns a physical permit"
    );
    let cancelled = prepared.remove(0).perform();
    assert!(f.ws.finish_pick(Some(cancelled), |_| ()).is_err());
    assert!(f
        .ws
        .prepare_pick_command(&c)
        .expect("permit returned")
        .is_some());
    drop(prepared);
}

#[test]
fn reference_requires_alias_and_saved_identity_before_prepared_work() {
    let mut f = fixture();
    let count = counts(&f);
    for mut destination in [
        json!({"path":path("one").display()}),
        json!({"target":local("one")}),
    ] {
        destination["dynamic_resolution"] = json!({"intent":"fake","generation":1});
        let c:Command=serde_json::from_value(json!({"Execute":{"id":"folders.open","args":{"intent":"invalid-ref-path","context":f.ws.capture_folder_context(None),"destination":destination}}})).expect("command");
        assert!(
            f.ws.prepare_pick_command(&c).is_err(),
            "a reference without a saved alias cannot authorize prepared work: {destination}"
        );
    }
    assert_eq!(count, counts(&f));
    let before = effects(&mut f.ws);
    let error=exec(&mut f.ws,"folders.resolve",json!({"target":template("{env:ROOT}"),"dynamic_resolution":{"intent":"fake","generation":1}})).expect_err("a typed target supplies no saved query identity");
    assert_eq!(json!(error)["kind"], "InvalidArguments");
    assert!(
        f.env.calls().is_empty(),
        "invalid reference must be validated before native inputs"
    );
    assert_eq!(before, effects(&mut f.ws));
}

#[test]
fn references_recheck_saved_identity_routing_and_unrelated_edits_at_handoff() {
    for change in [
        "target-before",
        "target-after",
        "route-before",
        "route-after",
        "unrelated-after",
    ] {
        let mut f = fixture();
        let id = add(&mut f, folder(template("{repo}")), None);
        let other = add(&mut f, folder(local("two")), None);
        let reference = explicit_ref(&mut f, &id, "handoff-ref", None);
        let r = pick(
            &mut f,
            json!({"path":"@alias0/","dynamic_resolution":reference}),
        )
        .expect("compose");
        let mut fence = expected(&r["alias"]);
        fence["dynamic_resolution"] = reference;
        let c:Command=serde_json::from_value(json!({"Execute":{"id":"folders.open","args":{"intent":"handoff-open","context":f.ws.capture_folder_context(None),"destination":{"path":"@alias0/"},"alias_expectation":fence}}})).expect("command");
        let outcome = if change.ends_with("after") {
            Some(
                f.ws.prepare_pick_command(&c)
                    .expect("prepare")
                    .expect("work")
                    .perform(),
            )
        } else {
            None
        };
        if change.starts_with("route") {
            f.ws.mounted_provider()
                .mount(path("route-change"), f.vfs.clone());
        } else {
            let changed_id = if change == "unrelated-after" {
                &other
            } else {
                &id
            };
            let mut record = f
                .store
                .load()
                .expect("load")
                .get_id(changed_id)
                .expect("record")
                .clone();
            if change == "unrelated-after" {
                record.name = "unrelated edit".into();
            } else {
                record.place = FavoritePlace::Folder(
                    serde_json::from_value::<quickthorn_api::FavoriteTarget>(local("two"))
                        .expect("local")
                        .into(),
                );
            }
            f.store
                .mutate(None, FavoriteMutation::Edit { record })
                .expect("edit");
            exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
        }
        let count = counts(&f);
        let before = effects(&mut f.ws);
        if let Some(outcome) = outcome {
            let result=f.ws.finish_pick(Some(outcome),|ws|ws.resolve_folder_destination(serde_json::from_value(json!({"path":"@alias0/","dynamic_resolution":{"intent":"handoff-ref","generation":1}})).expect("args")));
            if change == "unrelated-after" {
                assert_eq!(
                    json!(
                        result
                            .expect("unrelated revision allowed")
                            .expect("destination")
                            .target
                    ),
                    local("source")
                );
            } else {
                assert!(result.is_err(), "changed identity must refuse late work");
            }
        } else {
            assert!(
                f.ws.prepare_pick_command(&c).is_err(),
                "changed identity refused before work"
            );
        }
        assert_eq!(counts(&f), count);
        assert_eq!(before, effects(&mut f.ws));
    }
}

#[test]
fn reference_find_native_child_rebases_and_searches_exact_retained_identity() {
    use quickthorn_vfs::VfsProvider;
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}/{newest:*}")), None);
    let mut old = path("one/2026");
    old.push(native_child().into());
    f.vfs.mkdir(&old).expect("old native child");
    let mut new = path("two/2026");
    new.push(native_child().into());
    f.vfs.mkdir(&new).expect("new native child");
    let mut proof = new.clone();
    proof.push("proof".into());
    f.vfs.mkdir(&proof).expect("actual hit under native root");
    let reference = explicit_ref(&mut f, &id, "find-native-ref", None);
    let context = f.ws.capture_folder_context(None);
    exec(&mut f.ws,"folders.complete",json!({"intent":"find-native-complete","generation":1,"text":"@alias0/n","context":context,"len":20,"dynamic_resolution":reference})).expect("completion");
    let page = loop {
        let p =
            f.ws.folder_completion_window("find-native-complete", 1)
                .expect("page");
        if p.status != quickthorn_api::FolderWorkStatus::Pending {
            break p;
        }
        std::thread::yield_now();
    };
    let alias = json!(page
        .rows
        .iter()
        .find(|r| r.destination.target == favorite_local_target(&old))
        .expect("native child")
        .destination
        .alias
        .as_ref()
        .expect("alias"));
    let mut fence = expected(&alias);
    fence["dynamic_resolution"] = reference.clone();
    f.env.set(
        "ROOT",
        Some(
            std::path::PathBuf::from(if cfg!(windows) {
                "C:/activation/two"
            } else {
                "/activation/two"
            })
            .into_os_string(),
        ),
    );
    let before = effects(&mut f.ws);
    let e=prepared_exec(&mut f.ws,"find.start",json!({"root":alias["text"],"name":"proof","alias_expectations":[{"root_index":0,"expectation":fence}]})).expect_err("fresh Find base changed");
    let e = json!(e);
    let current = &e["kind"]["AliasPath"]["error"]["current"]["resolution"];
    assert_eq!(
        current["target"],
        json!(favorite_local_target(&new)),
        "Find rebase must retain native child, not its display spelling: {e}"
    );
    assert_eq!(before, effects(&mut f.ws));
    assert!(f.ws.find_session().is_none());
    let mut fence = expected(current);
    fence["dynamic_resolution"] = reference;
    prepared_exec(&mut f.ws,"find.start",json!({"root":current["text"],"name":"proof","alias_expectations":[{"root_index":0,"expectation":fence}]})).expect("fresh native Find root");
    while !f.ws.find_session().expect("find").is_complete() {
        std::thread::yield_now();
    }
    let result = query(&mut f.ws, json!({"Find":{"offset":0,"len":20}})).expect("Find result");
    let rows = result["Find"]["window"]["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["name"],
        proof.display(),
        "search must walk the actual non-Unicode root"
    );
}

#[test]
fn cancelled_evicted_reference_expires_while_its_blocked_worker_still_owns_admission() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{repo}")), None);
    let no_io = add(&mut f, folder(template("{env:ROOT}")), None);
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::Metadata);
    f.vfs.schedule(rule.on_path(&path("source/.git")));
    let reference = begin_source(
        &mut f,
        json!({"kind":"favorite","id":id}),
        "evicted-cancelled-ref",
        1,
        true,
    );
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(10)));
    exec(
        &mut f.ws,
        "folders.cancel",
        json!({"intent":"evicted-cancelled-ref"}),
    )
    .expect("cancel");
    assert_eq!(
        terminal(&mut f, "evicted-cancelled-ref", 1)["status"],
        "cancelled"
    );
    let count = counts(&f);
    let before = effects(&mut f.ws);
    for n in 0..32 {
        let _ = explicit_ref(&mut f, &no_io, &format!("evict-cancelled-{n}"), None);
    }
    let result = pick(
        &mut f,
        json!({"path":"@alias0/","dynamic_resolution":reference}),
    );
    gate.release();
    let e = json!(result.expect_err("evicted permission cannot authorize work"));
    assert_eq!(
        e["kind"]["DynamicTarget"]["error"]["kind"], "resolution_expired",
        "a cancelled worker is not an active pending query: {e}"
    );
    assert_eq!(counts(&f), count);
    assert_eq!(before, effects(&mut f.ws));
    let expired = query(
        &mut f.ws,
        json!({"FavoriteTargetResolution":{"intent":"evicted-cancelled-ref","generation":1}}),
    )
    .expect_err("late worker cannot restore evicted result");
    assert_eq!(
        json!(expired)["kind"]["DynamicTarget"]["error"]["kind"],
        "resolution_expired"
    );
}
