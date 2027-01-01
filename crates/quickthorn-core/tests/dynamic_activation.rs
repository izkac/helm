//! Task 4.5: production activation, independent of the preview query.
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
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(Timestamped(vfs.clone())));
    let mut ws = Workspace::new(mounts, path("source"), path("other")).expect("workspace");
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("attach");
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
                    alias: None,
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

#[cfg(any(windows, unix))]
fn large_native_directory(f: &mut Fx) -> (std::ffi::OsString, VPath) {
    use quickthorn_vfs::VfsProvider;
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
    let mut target = path("one");
    let mut native = std::ffi::OsString::from(if cfg!(windows) {
        "C:/activation/one"
    } else {
        "/activation/one"
    });
    for _ in 0..1400 {
        target.push(child.clone().into());
        native.push("/");
        native.push(&child);
        f.vfs.mkdir(&target).expect("native directory");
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
    assert!(bytes <= 32767, "environment storage bound");
    assert!(bytes <= 32768, "resolved path storage bound");
    assert!(
        serde_json::to_vec(&favorite_local_target(&target))
            .expect("json")
            .len()
            > 65536
    );
    (native, target)
}

#[cfg(any(windows, unix))]
fn native_activation_handoff(mode: &str) {
    {
        let mut f = fixture();
        let (native, target) = large_native_directory(&mut f);
        f.env.set("ROOT", Some(native));
        let group = (mode == "group").then(|| review_group(&mut f));
        let place = if mode == "pair" || mode == "pair_expected" {
            json!({"kind":"pair","left":template("{env:ROOT}"),"right":local("two")})
        } else {
            folder(template("{env:ROOT}"))
        };
        let id = add(&mut f, place, group.as_deref());
        let result = if let Some(group) = group {
            exec(&mut f.ws, "hotlist.open_group", json!({"group_id":group,"intent":"activation-group","generation":1}))
        } else {
            let mut args = json!({"id":id,"intent":"r1-native"});
            if mode == "expected" {
                let registry = quickthorn_core::build_registry().expect("registry");
                let keymap = quickthorn_core::default_keymap().expect("keymap");
                let q = serde_json::from_value(json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"favorite","id":id},"context":f.ws.capture_folder_context(None),"intent":"r1-preview","generation":1}}})).expect("query");
                let mut preview = json!(quickthorn_core::handle_query(Some(&mut f.ws), &registry, &keymap, q).expect("explicit preview"))["FavoriteTargetResolution"].clone();
                while preview["status"] == "pending" {
                    std::thread::yield_now();
                    let q = serde_json::from_value(json!({"FavoriteTargetResolution":{"intent":"r1-preview","generation":1}})).expect("status query");
                    preview = json!(quickthorn_core::handle_query(Some(&mut f.ws), &registry, &keymap, q).expect("preview status"))["FavoriteTargetResolution"].clone();
                }
                assert_eq!(preview["outcome"]["destination"]["target"], json!(favorite_local_target(&target)));
                args["expected"] = preview["outcome"]["destination"]["target"].clone();
            }
            if mode == "pair_expected" { args["expected_pair"] = json!({"left":favorite_local_target(&target),"right":local("two")}); }
            exec(&mut f.ws, "hotlist.go", args)
        }.expect("valid native activation");
        if mode == "single" || mode == "expected" {
            assert_eq!(settle(&mut f.ws, result)["status"], "opened");
        }
        assert_eq!(
            f.ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("arrival")
                .path(),
            &target
        );
        let before = std::fs::read(f._dir.path().join("hotlist.toml")).expect("store bytes");
        assert!(f
            .store
            .mutate(
                None,
                FavoriteMutation::Edit {
                    record: FavoriteRecord {
                        id: id.clone(),
                        name: "oversize literal".into(),
                        place: FavoritePlace::Folder(FavoritePlaceTarget {
                            target: favorite_local_target(&target),
                            view: None
                        }),
                        group_id: None,
                        alias: None,
                        quick_key: None
                    }
                }
            )
            .is_err());
        assert_eq!(
            std::fs::read(f._dir.path().join("hotlist.toml")).expect("unchanged store"),
            before
        );
    }
}

#[test]
#[cfg(any(windows, unix))]
fn group4_r1_native_identity_expected_handoff() {
    native_activation_handoff("expected");
}

#[test]
#[cfg(any(windows, unix))]
fn group4_r1_native_identity_single_handoff() {
    native_activation_handoff("single");
}

#[test]
#[cfg(any(windows, unix))]
fn group4_r1_native_identity_pair_handoff() {
    native_activation_handoff("pair");
}

#[test]
#[cfg(any(windows, unix))]
fn group4_r1_native_identity_group_handoff() {
    native_activation_handoff("group");
}

#[test]
#[cfg(any(windows, unix))]
fn group4_r1_native_identity_pair_expected_handoff() {
    native_activation_handoff("pair_expected");
}

fn review_group(f: &mut Fx) -> String {
    f.store
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: String::new(),
                    name: "review group".into(),
                },
            },
        )
        .expect("group");
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    f.store
        .load()
        .expect("load")
        .groups()
        .last()
        .expect("group")
        .id
        .clone()
}

#[test]
fn group4_r3_catalogue_pair_and_group_repo_fail_virtual_without_provider_work_or_effects() {
    for group in [false, true] {
        let mut f = fixture();
        for pane in [PaneSide::Left, PaneSide::Right] {
            while !f
                .ws
                .column(pane)
                .active()
                .file()
                .expect("file")
                .session()
                .is_complete()
            {
                std::thread::yield_now();
            }
        }
        let group_id = group.then(|| review_group(&mut f));
        let place = if group {
            folder(template("{repo}"))
        } else {
            json!({"kind":"pair","left":template("{repo}"),"right":template("{repo}")})
        };
        let id = add(&mut f, place, group_id.as_deref());
        f.ws.navigate_route(
            PaneSide::Left,
            quickthorn_api::PaneRoute::Network {
                view: quickthorn_api::NetworkRouteView::SavedConnected,
                filter: String::new(),
                cursor: None,
            },
        )
        .expect("catalogue route");
        for op in [
            quickthorn_testkit::OpKind::List,
            quickthorn_testkit::OpKind::Metadata,
        ] {
            f.vfs.schedule(quickthorn_testkit::FaultRule::delay(
                op,
                std::time::Duration::ZERO,
            ));
        }
        let before = f.ws.session_snapshot();
        let error = if group {
            json!(exec(
                &mut f.ws,
                "hotlist.open_group",
                json!({"group_id":group_id,"intent":"catalogue-group","generation":1})
            )
            .expect_err("virtual group"))
        } else {
            json!(exec(&mut f.ws, "hotlist.go", json!({"id":id})).expect_err("virtual pair"))
        };
        let expected = json!({"kind":"unsupported_location","cause":"virtual"});
        if group {
            assert_eq!(
                error["kind"]["GroupNothingOpened"]["entries"][0]["resolution"]["outcome"]["error"]
                    ["kind"]["DynamicTarget"]["error"],
                expected
            );
        } else {
            let errors = error["kind"]["PairSideInvalid"]["dynamic_errors"]
                .as_array()
                .expect("side errors");
            assert_eq!(errors.len(), 2);
            assert!(errors.iter().all(|e| e["error"] == expected), "{error}");
        }
        assert!(f.vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
        assert_eq!(before, f.ws.session_snapshot());
    }
}

#[test]
fn group4_r4_failed_entry_facts_exclude_other_entries_inputs_and_keep_shared_native_cache() {
    use quickthorn_vfs::VfsProvider;
    let mut f = fixture();
    let group = review_group(&mut f);
    let missing = "MISSING";
    add(
        &mut f,
        folder(template(&format!("{{env:{missing}}}"))),
        Some(&group),
    );
    let names: Vec<_> = (0..32).map(|i| format!("INPUT_{i}")).collect();
    for name in &names {
        f.env.set(name, Some("x".into()));
    }
    let suffix: String = names.iter().map(|name| format!("{{env:{name}}}")).collect();
    let path = path(&format!("one/{}", "x".repeat(names.len())));
    f.vfs.mkdir(&path).expect("literal native destination");
    let text = format!(
        "{}{}",
        if cfg!(windows) {
            "C:/activation/one/"
        } else {
            "/activation/one/"
        },
        suffix
    );
    add(&mut f, folder(template(&text)), Some(&group));
    let result = exec(
        &mut f.ws,
        "hotlist.open_group",
        json!({"group_id":group,"intent":"activation-group","generation":1}),
    )
    .expect("one successful entry");
    let entries = result["GroupOpen"]["entries"].as_array().expect("entries");
    assert_eq!(entries[0]["outcome"]["kind"], "failed");
    assert_eq!(
        entries[0]["resolution"]["facts"]["variables"],
        json!([missing])
    );
    assert_eq!(entries[1]["outcome"]["kind"], "opened");
    assert_eq!(entries[1]["resolution"]["facts"]["variables"], json!(names));
    assert!(entries.iter().all(|e| e["resolution"]["facts"]["variables"]
        .as_array()
        .expect("facts")
        .len()
        <= 32));
    assert_eq!(
        f.env.calls().len(),
        names.len() + 1,
        "each distinct variable is read once across the group"
    );
}
fn settle(ws: &mut Workspace, r: Value) -> Value {
    let mut r = r["FolderOpen"].clone();
    for _ in quickthorn_testkit::tries() {
        if r["status"] != "pending" {
            if r["status"] == "opened" {
                for pane in [PaneSide::Left, PaneSide::Right] {
                    for tab in ws.column(pane).tabs() {
                        if json!(tab.id()) == r["tab"] {
                            while !tab.file().expect("arrival").session().is_complete() {
                                std::thread::yield_now();
                            }
                        }
                    }
                }
            }
            return r;
        }
        r = json!(ws
            .folder_open_result(r["intent"].as_str().expect("intent"))
            .expect("status"));
        std::thread::yield_now();
    }
    panic!("activation did not settle: {r}");
}
#[test]
fn fresh_activation_modes_delegate_once_and_preserve_favorite_identity() {
    for (mode, pane, new) in [
        ("current", PaneSide::Left, false),
        ("new_tab", PaneSide::Left, true),
        ("other", PaneSide::Right, false),
        ("other_new_tab", PaneSide::Right, true),
    ] {
        let mut f = fixture();
        let id = add(&mut f, folder(template("{env:ROOT}/{yyyy}")), None);
        let before = f.ws.column(pane).tabs().len();
        let r = exec(&mut f.ws, "hotlist.go", json!({"id":id,"mode":mode})).expect("activation");
        let r = settle(&mut f.ws, r);
        assert_eq!(r["status"], "opened");
        assert_eq!(
            f.ws.column(pane).active().file().expect("file").path(),
            &path("one/2026")
        );
        assert_eq!(f.ws.column(pane).tabs().len(), before + usize::from(new));
        assert_eq!(f.env.calls(), vec!["ROOT"]);
        assert_eq!(
            r["resolution"]["outcome"]["destination"]["target"],
            local("one/2026")
        );
        assert!(matches!(
            f.store
                .load()
                .expect("store")
                .get_id(&id)
                .expect("record")
                .place,
            FavoritePlace::Folder(FavoritePlaceTarget {
                target: quickthorn_api::FavoriteTarget::Template { .. },
                ..
            })
        ));
    }
}
#[test]
fn changed_preview_returns_fresh_resolution_with_zero_effects() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let before = f.ws.session_snapshot();
    let r = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"expected":local("two"),"mode":"new_tab","intent":"changed","generation":3}),
    )
    .expect("activation");
    let r = settle(&mut f.ws, r);
    assert_eq!(r["status"], "resolution_changed");
    assert_eq!(
        r["resolution"]["outcome"]["destination"]["target"],
        local("one")
    );
    assert_eq!(r["resolution"]["generation"], 3);
    assert_eq!(before, f.ws.session_snapshot());
}
#[test]
fn failed_dynamic_resolution_makes_no_empty_tab() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ABSENT}")), None);
    let before = f.ws.session_snapshot();
    let r = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"mode":"other_new_tab"}),
    )
    .expect("acceptance");
    let r = settle(&mut f.ws, r);
    assert_eq!(r["status"], "failed");
    assert_eq!(
        r["error"]["kind"]["DynamicTarget"]["error"]["kind"],
        "undefined_variable"
    );
    assert_eq!(before, f.ws.session_snapshot());
}
#[test]
fn typed_folder_open_and_same_folder_use_shared_activation() {
    let mut f = fixture();
    let context = f.ws.capture_folder_context(None);
    let r=exec(&mut f.ws,"folders.open",json!({"destination":{"target":template("{env:ROOT}"),"source":"favorites"},"context":context,"intent":"folder","generation":1})).expect("open");
    assert_eq!(settle(&mut f.ws, r)["status"], "opened");
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let r = exec(&mut f.ws, "hotlist.go", json!({"id":id})).expect("same");
    assert_eq!(settle(&mut f.ws, r)["status"], "unchanged");
}
#[test]
fn pair_resolves_saved_sides_before_swap_and_supports_undo() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{repo}/docs"),"right":template("{env:ROOT}/{yyyy}")}),
        None,
    );
    let r=exec(&mut f.ws,"hotlist.go",json!({"id":id,"swap":true,"expected_pair":{"left":local("source/docs"),"right":local("one/2026")}})).expect("pair");
    assert_eq!(
        r["PairOpen"]["resolutions"]["left"]["outcome"]["destination"]["target"],
        local("source/docs")
    );
    assert_eq!(
        f.ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("right")
            .path(),
        &path("source/docs")
    );
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("left")
            .path(),
        &path("one/2026")
    );
    exec(&mut f.ws, "hotlist.undo_open", Value::Null).expect("undo");
    assert_eq!(f.ws.column(PaneSide::Left).tabs().len(), 1);
    assert_eq!(f.ws.column(PaneSide::Right).tabs().len(), 1);
}
#[test]
fn pair_mismatch_checks_both_sides_without_installing() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}"),"right":template("{env:ROOT}/{yyyy}")}),
        None,
    );
    let before = f.ws.session_snapshot();
    let e = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"expected_pair":{"left":local("two"),"right":local("two/2026")}}),
    )
    .expect_err("changed");
    let e = json!(e);
    assert_eq!(
        e["kind"]["PairResolutionChanged"]["resolutions"]["right"]["outcome"]["destination"]
            ["target"],
        local("one/2026")
    );
    assert_eq!(before, f.ws.session_snapshot());
}
#[test]
fn pair_collects_both_dynamic_errors() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:MISSING_LEFT}"),"right":template("{env:MISSING_RIGHT}")}),
        None,
    );
    let before = f.ws.session_snapshot();
    let e = json!(exec(&mut f.ws, "hotlist.go", json!({"id":id})).expect_err("invalid"));
    assert_eq!(
        e["kind"]["PairSideInvalid"]["sides"],
        json!(["left", "right"])
    );
    assert_eq!(
        e["kind"]["PairSideInvalid"]["dynamic_errors"]
            .as_array()
            .expect("errors")
            .len(),
        f.env.calls().len()
    );
    assert_eq!(before, f.ws.session_snapshot());
}

#[test]
fn group_partial_failure_keeps_saved_order_and_has_no_failed_placeholder() {
    let mut f = fixture();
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
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    let group = f.store.load().expect("load").groups()[0].id.clone();
    let first = add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    let bad = add(&mut f, folder(template("{env:ABSENT}")), Some(&group));
    let last = add(&mut f, folder(local("two")), Some(&group));
    let r = exec(
        &mut f.ws,
        "hotlist.open_group",
        json!({"group_id":group,"intent":"activation-group","generation":1}),
    )
    .expect("group");
    let e = r["GroupOpen"]["entries"].as_array().expect("entries");
    assert_eq!(
        e.iter()
            .map(|e| e["id"].as_str().expect("id"))
            .collect::<Vec<_>>(),
        vec![first.as_str(), bad.as_str(), last.as_str()]
    );
    assert_eq!(e[0]["outcome"]["kind"], "opened");
    assert_eq!(e[1]["outcome"]["kind"], "failed");
    assert_eq!(e[1]["outcome"]["tab"], Value::Null);
    assert_eq!(e[2]["outcome"]["kind"], "opened");
    assert_eq!(
        f.ws.column(PaneSide::Left).tabs().len(),
        1 + e
            .iter()
            .filter(|e| e["outcome"]["kind"] == "opened")
            .count()
    );
    assert_eq!(
        e[0]["resolution"]["outcome"]["destination"]["target"],
        local("one")
    );
    exec(&mut f.ws, "hotlist.undo_open", Value::Null).expect("undo");
    assert_eq!(f.ws.column(PaneSide::Left).tabs().len(), 1);
}

#[derive(Default)]
struct NativeGate {
    state: std::sync::Mutex<(bool, bool)>,
    wake: std::sync::Condvar,
}
impl NativeGate {
    fn wait(&self) {
        let g = self.state.lock().expect("lock");
        let (g, t) = self
            .wake
            .wait_timeout_while(g, std::time::Duration::from_secs(10), |s| !s.0)
            .expect("wait");
        assert!(!t.timed_out() && g.0);
    }
    fn release(&self) {
        self.state.lock().expect("lock").1 = true;
        self.wake.notify_all();
    }
}
impl quickthorn_core::EnvLookup for NativeGate {
    fn var_os(&self, _: &str) -> Option<std::ffi::OsString> {
        let mut g = self.state.lock().expect("lock");
        g.0 = true;
        self.wake.notify_all();
        while !g.1 {
            g = self.wake.wait(g).expect("wait");
        }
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
        )
    }
}
#[test]
fn shipping_prepared_boundary_releases_host_lock_and_rejects_stale_capture() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}"),"right":local("two")}),
        None,
    );
    let gate = Arc::new(NativeGate::default());
    f.ws.set_env_lookup(gate.clone());
    let ws = Arc::new(std::sync::Mutex::new(f.ws));
    let owner = ws.clone();
    let worker = std::thread::spawn(move || {
        let prepared = owner
            .lock()
            .expect("lock")
            .prepare_favorite_activation_command(
                &quickthorn_core::build_registry().expect("registry"),
                "hotlist.go",
                &json!({"id":id,"intent":"blocked"}),
            )
            .expect("prepare")
            .expect("activation");
        let result = prepared.perform();
        owner
            .lock()
            .expect("lock")
            .finish_favorite_activation(result)
    });
    gate.wait();
    {
        let mut ws = ws.lock().expect("workspace available during native lookup");
        exec(&mut ws, "tab.new", Value::Null).expect("responsive command");
        exec(&mut ws, "folders.cancel", json!({"intent":"blocked"})).expect("cancel");
    }
    gate.release();
    let e = worker.join().expect("thread").expect_err("cancelled");
    assert!(matches!(
        quickthorn_api::ApiError::from(e).kind,
        quickthorn_api::ApiErrorKind::DynamicTarget { .. }
    ));
    assert_eq!(
        ws.lock()
            .expect("lock")
            .column(PaneSide::Right)
            .tabs()
            .len(),
        1
    );
}

#[test]
fn source_capture_stale_precedes_expected_mismatch_for_single_activation() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let gate = Arc::new(NativeGate::default());
    f.ws.set_env_lookup(gate.clone());
    let r = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"expected":local("two"),"intent":"stale"}),
    )
    .expect("pending");
    gate.wait();
    f.ws.navigate(PaneSide::Left, path("two"))
        .expect("navigate");
    gate.release();
    let r = settle(&mut f.ws, r);
    assert_eq!(r["status"], "stale");
    assert_eq!(r["error"]["kind"], "FolderTargetStale");
}

#[test]
fn incompatible_expectations_are_refused_before_native_inputs_or_tabs() {
    let mut f = fixture();
    let single = add(&mut f, folder(template("{env:ROOT}")), None);
    let pair = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}"),"right":local("two")}),
        None,
    );
    let before = f.ws.session_snapshot();
    for args in [
        json!({"id":single,"expected_pair":{"left":local("one"),"right":local("two")}}),
        json!({"id":single,"expected":template("{env:ROOT}")}),
        json!({"id":pair,"expected":local("one")}),
        json!({"id":pair,"side":"left","expected":local("one")}),
        json!({"id":pair,"mode":"new_tab"}),
        json!({"id":single,"mode":"switch_tab"}),
    ] {
        exec(&mut f.ws, "hotlist.go", args).expect_err("incompatible");
        assert_eq!(before, f.ws.session_snapshot());
        assert!(f.env.calls().is_empty());
    }
}
#[test]
fn pair_remote_date_mismatch_has_resolution_without_connection_acceptance() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":local("two"),"right":{"kind":"remote_template","connection_id":"offline","template":"logs/{yyyy}"}}),
        None,
    );
    let before = f.ws.session_snapshot();
    let attempts = f.ws.connection_attempts().generation();
    let e=json!(exec(&mut f.ws,"hotlist.go",json!({"id":id,"swap":true,"expected_pair":{"left":local("two"),"right":{"kind":"saved_connection","connection_id":"offline","relative_path":"logs/2025"}}})).expect_err("changed"));
    assert_eq!(
        e["kind"]["PairResolutionChanged"]["resolutions"]["right"]["outcome"]["destination"]
            ["target"],
        json!({"kind":"saved_connection","connection_id":"offline","relative_path":"logs/2026"})
    );
    assert_eq!(f.ws.connection_attempts().generation(), attempts);
    assert_eq!(before, f.ws.session_snapshot());
}
#[test]
fn binding_payload_and_compatibility_core_caller_resolve_without_preview() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let binding: quickthorn_api::FavoriteBindingArgs =
        serde_json::from_value(json!({"id":id})).expect("binding");
    assert!(
        serde_json::from_value::<quickthorn_api::FavoriteBindingArgs>(
            json!({"id":id,"expected":local("one")})
        )
        .is_err()
    );
    let r = exec(&mut f.ws, "hotlist.go", json!(binding)).expect("binding activation");
    assert_eq!(settle(&mut f.ws, r)["status"], "opened");
    f.ws.navigate(PaneSide::Left, path("source"))
        .expect("source");
    f.ws.hotlist_go_args(quickthorn_api::HotlistGoArgs {
        id: Some(id),
        ..Default::default()
    })
    .expect("core caller");
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("one")
    );
    assert_eq!(f.env.calls(), vec!["ROOT", "ROOT"]);
}

#[test]
fn pair_freezes_both_native_inputs_before_first_provider_probe() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{repo}/docs"),"right":template("{env:ROOT}/{yyyy}")}),
        None,
    );
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::Metadata);
    f.vfs.schedule(rule.on_path(&path("source/.git")));
    let prepared =
        f.ws.prepare_favorite_activation_command(
            &quickthorn_core::build_registry().expect("registry"),
            "hotlist.go",
            &json!({"id":id}),
        )
        .expect("prepare")
        .expect("activation");
    let worker = std::thread::spawn(move || prepared.perform());
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(10)));
    f.env.set(
        "ROOT",
        Some(
            format!(
                "{}two",
                if cfg!(windows) {
                    "C:/activation/"
                } else {
                    "/activation/"
                }
            )
            .into(),
        ),
    );
    gate.release();
    let r = json!(f
        .ws
        .finish_favorite_activation(worker.join().expect("worker"))
        .expect("finish"));
    assert_eq!(
        r["PairOpen"]["resolutions"]["right"]["outcome"]["destination"]["target"],
        local("one/2026")
    );
    assert_eq!(f.env.calls(), vec!["ROOT"]);
}
#[test]
fn changed_favorite_during_concrete_preflight_cannot_install_a_tab() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let before = f.ws.session_snapshot();
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::Metadata);
    f.vfs.schedule(rule.on_path(&path("one")));
    let r = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"intent":"late-source","mode":"new_tab"}),
    )
    .expect("start");
    // Poll commits resolution into the ordinary listing worker, which blocks.
    for _ in quickthorn_testkit::tries() {
        f.ws.poll_folder_work();
        if f.vfs.fault_reports().iter().any(|r| r.calls_seen > 0) {
            break;
        }
        std::thread::yield_now();
    }
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(10)));
    let mut record = f
        .store
        .load()
        .expect("load")
        .get_id(&id)
        .expect("record")
        .clone();
    record.place = FavoritePlace::Folder(FavoritePlaceTarget {
        target: serde_json::from_value(template("{env:ROOT}/{yyyy}")).expect("target"),
        view: None,
    });
    f.store
        .mutate(None, FavoriteMutation::Edit { record })
        .expect("edit");
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    gate.release();
    let r = settle(&mut f.ws, r);
    assert_eq!(r["status"], "stale");
    assert_eq!(before, f.ws.session_snapshot());
}

#[test]
fn abandoned_prepared_owners_release_shared_permits_without_a_worker() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":local("one"),"right":local("two")}),
        None,
    );
    for generation in 0..16 {
        let prepared =
            f.ws.prepare_favorite_activation_command(
                &quickthorn_core::build_registry().expect("registry"),
                "hotlist.go",
                &json!({"id":id,"intent":"abandoned","generation":generation}),
            )
            .expect("admission after drop")
            .expect("prepared");
        drop(prepared);
        f.ws.poll_folder_work();
    }
    assert_eq!(f.ws.column(PaneSide::Left).tabs().len(), 1);
}

#[test]
fn resolution_status_query_cannot_publish_queued_activation_focus() {
    let mut f = fixture();
    f.ws.navigate(PaneSide::Left, path("one")).expect("source");
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let gate = Arc::new(NativeGate::default());
    f.ws.set_env_lookup(gate.clone());
    exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"intent":"query-isolation","generation":1}),
    )
    .expect("start");
    gate.wait();
    f.ws.set_active_side(PaneSide::Right);
    gate.release();
    for _ in quickthorn_testkit::tries() {
        let r =
            f.ws.dynamic_resolution_status("query-isolation", 1)
                .expect("resolution status");
        if r.status != quickthorn_api::DynamicResolutionStatus::Pending {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        f.ws.active_side(),
        PaneSide::Right,
        "query must leave activation effects queued"
    );
    let r =
        f.ws.folder_open_result("query-isolation")
            .expect("activation status");
    assert_eq!(r.status, quickthorn_api::FolderWorkStatus::Unchanged);
    assert_eq!(f.ws.active_side(), PaneSide::Left);
}

#[test]
fn activation_never_reuses_an_identical_completed_preview_snapshot() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let args = quickthorn_api::DynamicResolveArgs {
        source: quickthorn_api::DynamicResolveSource::Favorite {
            id: id.clone(),
            side: None,
        },
        context: f.ws.capture_folder_context(None),
        intent: "preview-then-open".into(),
        generation: 1,
        allow_filesystem: true,
        native_variables: quickthorn_api::NativeVariablePolicy::Literal,
        current_folder: None,
    };
    f.ws.begin_dynamic_resolution(args).expect("preview");
    for _ in quickthorn_testkit::tries() {
        if f.ws
            .dynamic_resolution_status("preview-then-open", 1)
            .expect("status")
            .status
            != quickthorn_api::DynamicResolutionStatus::Pending
        {
            break;
        }
        std::thread::yield_now();
    }
    f.env.set(
        "ROOT",
        Some(
            format!(
                "{}two",
                if cfg!(windows) {
                    "C:/activation/"
                } else {
                    "/activation/"
                }
            )
            .into(),
        ),
    );
    let r = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"intent":"preview-then-open","generation":1,"expected":local("one")}),
    )
    .expect("fresh activation");
    let r = settle(&mut f.ws, r);
    assert_eq!(r["status"], "resolution_changed");
    assert_eq!(
        r["resolution"]["outcome"]["destination"]["target"],
        local("two")
    );
    assert_eq!(f.env.calls(), vec!["ROOT", "ROOT"]);
}

#[test]
fn dynamic_switch_tab_uses_exact_captured_existing_tab() {
    let mut f = fixture();
    let source = f.ws.column(PaneSide::Left).active().id();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let r = exec(&mut f.ws, "hotlist.go", json!({"id":id,"mode":"new_tab"})).expect("new");
    let r = settle(&mut f.ws, r);
    let opened = r["tab"].clone();
    let tab = f.ws.column(PaneSide::Left).active();
    let existing = json!({"pane":"left","tab":tab.id(),"route_generation":tab.route_generation()});
    f.ws.activate_tab_by_id(source).expect("source");
    let context = f.ws.capture_folder_context(None);
    let r=exec(&mut f.ws,"folders.open",json!({"destination":{"favorite_id":id,"source":"favorites"},"context":context,"intent":"switch","mode":"switch_tab","existing_tab":existing,"expected":local("one")})).expect("switch");
    let r = settle(&mut f.ws, r);
    assert_eq!(r["status"], "switched");
    assert_eq!(r["tab"], opened);
    assert_eq!(f.ws.column(PaneSide::Left).tabs().len(), 2);
}
#[test]
fn concrete_arrival_teaches_recents_without_merging_favorite_ids() {
    let mut f = fixture();
    let literal = add(&mut f, folder(local("one")), None);
    let dynamic = add(&mut f, folder(template("{env:ROOT}")), None);
    let r = exec(&mut f.ws, "hotlist.go", json!({"id":dynamic})).expect("open");
    settle(&mut f.ws, r);
    let recent =
        f.ws.folder_search(quickthorn_api::FolderSearchArgs {
            source: quickthorn_api::FolderSearchSource::Recent,
            ..Default::default()
        })
        .expect("recents");
    assert_eq!(recent.total, 1);
    assert_eq!(json!(recent.rows[0].target), local("one"));
    let favorites =
        f.ws.folder_search(quickthorn_api::FolderSearchArgs {
            source: quickthorn_api::FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("favorites");
    let ids = favorites
        .rows
        .iter()
        .filter_map(|r| r.favorite_id.as_deref())
        .collect::<Vec<_>>();
    assert!(ids.contains(&literal.as_str()));
    assert!(ids.contains(&dynamic.as_str()));
    assert_eq!(favorites.total, ids.len() as u64);
}
#[test]
fn newest_activation_compares_fresh_typed_choice_without_a_tab() {
    let mut f = fixture();
    let root = if cfg!(windows) {
        "C:/activation"
    } else {
        "/activation"
    };
    let id = add(
        &mut f,
        folder(template(&format!("{root}/{{newest:*}}"))),
        None,
    );
    let before = f.ws.session_snapshot();
    let r = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"expected":local("one"),"mode":"new_tab"}),
    )
    .expect("newest");
    let r = settle(&mut f.ws, r);
    assert_eq!(r["status"], "resolution_changed");
    assert_eq!(
        r["resolution"]["outcome"]["destination"]["target"],
        local("two")
    );
    assert_eq!(before, f.ws.session_snapshot());
}

#[test]
fn group_membership_change_after_preparation_is_stale_before_any_install() {
    let mut f = fixture();
    f.store
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: String::new(),
                    name: "g".into(),
                },
            },
        )
        .expect("group");
    let group = f.store.load().expect("load").groups()[0].id.clone();
    exec(&mut f.ws, "hotlist.refresh", Value::Null).expect("refresh");
    add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    let prepared =
        f.ws.prepare_favorite_activation_command(
            &quickthorn_core::build_registry().expect("registry"),
            "hotlist.open_group",
            &json!({"group_id":group,"intent":"activation-group","generation":1}),
        )
        .expect("prepare")
        .expect("owner");
    let outcome = prepared.perform();
    add(&mut f, folder(local("two")), Some(&group));
    let before = f.ws.session_snapshot();
    assert_eq!(
        f.ws.finish_favorite_activation(outcome).expect_err("stale"),
        quickthorn_core::CoreError::FolderTargetStale
    );
    assert_eq!(before, f.ws.session_snapshot());
}

#[test]
fn pair_error_wire_keeps_legacy_omission_and_new_typed_array() {
    let old: quickthorn_api::ApiErrorKind =
        serde_json::from_value(json!({"PairSideInvalid":{"sides":["left"]}})).expect("old payload");
    assert_eq!(json!(old), json!({"PairSideInvalid":{"sides":["left"]}}));
    let kind = quickthorn_api::ApiErrorKind::PairSideInvalid {
        sides: vec![quickthorn_api::PairSide::Right],
        dynamic_errors: vec![quickthorn_api::DynamicPairSideError {
            side: quickthorn_api::PairSide::Right,
            error: quickthorn_api::DynamicTargetError::UndefinedVariable {
                name: "ABSENT".into(),
            },
        }]
        .into(),
    };
    let wire = json!(kind);
    assert_eq!(
        wire["PairSideInvalid"]["dynamic_errors"],
        json!([{"side":"right","error":{"kind":"undefined_variable","name":"ABSENT"}}])
    );
    assert_eq!(
        serde_json::from_value::<quickthorn_api::ApiErrorKind>(wire).expect("round trip"),
        kind
    );
}

#[test]
fn older_prepared_generation_cannot_cancel_a_newer_pair_activation() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":local("one"),"right":local("two")}),
        None,
    );
    let registry = quickthorn_core::build_registry().expect("registry");
    let latest =
        f.ws.prepare_favorite_activation_command(
            &registry,
            "hotlist.go",
            &json!({"id":id,"intent":"generation","generation":7}),
        )
        .expect("latest")
        .expect("owner");
    let older = f.ws.prepare_favorite_activation_command(
        &registry,
        "hotlist.go",
        &json!({"id":id,"intent":"generation","generation":6}),
    );
    assert!(
        matches!(
            older,
            Err(quickthorn_core::CoreError::InvalidArguments { .. })
        ),
        "older generation refused before cancelling latest"
    );
    f.ws.finish_favorite_activation(latest.perform())
        .expect("latest still accepted");
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("one")
    );
}

#[test]
fn headless_wait_returns_changed_outcome_and_compatibility_keeps_typed_failure() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"intent":"headless-changed","expected":local("two")}),
    )
    .expect("start");
    let result =
        f.ws.wait_folder_open("headless-changed", std::time::Duration::from_secs(10))
            .expect("typed changed outcome");
    assert_eq!(
        result.status,
        quickthorn_api::FolderWorkStatus::ResolutionChanged
    );
    let bad = add(&mut f, folder(template("{env:ABSENT}")), None);
    assert!(matches!(
        f.ws.hotlist_go_args(quickthorn_api::HotlistGoArgs {
            id: Some(bad),
            ..Default::default()
        }),
        Err(quickthorn_core::CoreError::DynamicTarget { .. })
    ));
}

#[test]
fn dynamic_pair_failure_also_reports_an_invalid_concrete_remote_side() {
    let mut f = fixture();
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ABSENT}"),"right":{"kind":"saved_connection","connection_id":"forgotten","relative_path":""}}),
        None,
    );
    let before = f.ws.session_snapshot();
    let e = json!(exec(&mut f.ws, "hotlist.go", json!({"id":id})).expect_err("both invalid"));
    assert_eq!(
        e["kind"]["PairSideInvalid"]["sides"],
        json!(["left", "right"])
    );
    assert_eq!(
        e["kind"]["PairSideInvalid"]["dynamic_errors"]
            .as_array()
            .expect("typed errors")
            .len(),
        f.env.calls().len()
    );
    assert_eq!(before, f.ws.session_snapshot());
}

#[test]
fn remote_dynamic_pair_acceptance_and_retained_status_keep_resolution_provenance() {
    let mut f = fixture();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let connections = quickthorn_core::ConnectionStore::at(f._dir.path().join("connections.toml"));
    let connection = connections
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "offline".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "127.0.0.1".into(),
            port,
            username: "nobody".into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("connection")
        .id;
    f.ws.set_connection_store(connections);
    let id = add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}"),"right":{"kind":"remote_template","connection_id":connection,"template":"logs/{yyyy}"}}),
        None,
    );
    let r = exec(&mut f.ws, "hotlist.go", json!({"id":id})).expect("pair");
    let outcome = &r["PairOpen"]["right"]["outcome"];
    assert_eq!(outcome["kind"], "pending_connection");
    let intent = outcome["intent"].as_str().expect("intent");
    let status = json!(f.ws.folder_open_result(intent).expect("side status"));
    assert_eq!(
        status["resolution"]["canonical_target"],
        json!({"kind":"remote_template","connection_id":connection,"template":"logs/{yyyy}"})
    );
    assert_eq!(
        status["resolution"]["outcome"]["destination"]["target"],
        json!({"kind":"saved_connection","connection_id":connection,"relative_path":"logs/2026"})
    );
    exec(&mut f.ws, "hotlist.undo_open", Value::Null).expect("undo accepted remote");
    assert_eq!(f.ws.column(PaneSide::Left).tabs().len(), 1);
    assert_eq!(f.ws.column(PaneSide::Right).tabs().len(), 1);
}

#[test]
fn supersession_during_concrete_preflight_cancels_old_work_before_retry() {
    let mut f = fixture();
    let id = add(&mut f, folder(template("{env:ROOT}")), None);
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::Metadata);
    f.vfs.schedule(rule.on_path(&path("one")));
    exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":id,"intent":"handoff","generation":1,"mode":"new_tab"}),
    )
    .expect("old start");
    for _ in quickthorn_testkit::tries() {
        f.ws.poll_folder_work();
        if f.vfs.fault_reports().iter().any(|r| r.calls_seen > 0) {
            break;
        }
        std::thread::yield_now();
    }
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(10)));
    f.env.set(
        "ROOT",
        Some(
            format!(
                "{}two",
                if cfg!(windows) {
                    "C:/activation/"
                } else {
                    "/activation/"
                }
            )
            .into(),
        ),
    );
    let newer = json!({"id":id,"intent":"handoff","generation":2,"mode":"new_tab"});
    let refused = exec(&mut f.ws, "hotlist.go", newer.clone());
    gate.release();
    assert!(
        matches!(
            refused,
            Err(quickthorn_api::ApiError {
                kind: quickthorn_api::ApiErrorKind::FavoriteBusy,
                ..
            })
        ),
        "old worker retains its permit until its real exit"
    );
    let mut accepted = None;
    for _ in quickthorn_testkit::tries() {
        match exec(&mut f.ws, "hotlist.go", newer.clone()) {
            Ok(r) => {
                accepted = Some(r);
                break;
            }
            Err(e) if e.kind == quickthorn_api::ApiErrorKind::FavoriteBusy => {
                std::thread::yield_now()
            }
            Err(e) => panic!("retry: {e:?}"),
        }
    }
    let r = settle(&mut f.ws, accepted.expect("new activation admitted"));
    assert_eq!(r["status"], "opened");
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("arrival")
            .path(),
        &path("two")
    );
    assert_eq!(f.ws.column(PaneSide::Left).tabs().len(), 2);
}

#[test]
fn distinct_dynamic_favorites_never_merge_pending_intents_by_concrete_path() {
    let mut f = fixture();
    let first = add(&mut f, folder(template("{env:ROOT}")), None);
    let native = if cfg!(windows) {
        "C:/activation/one"
    } else {
        "/activation/one"
    };
    let second = add(&mut f, folder(template(native)), None);
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::Metadata);
    f.vfs.schedule(rule.on_path(&path("one")));
    let a = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":first,"intent":"separate-a","mode":"new_tab"}),
    )
    .expect("first");
    for _ in quickthorn_testkit::tries() {
        f.ws.poll_folder_work();
        if f.vfs.fault_reports().iter().any(|r| r.calls_seen > 0) {
            break;
        }
        std::thread::yield_now();
    }
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(10)));
    let b = exec(
        &mut f.ws,
        "hotlist.go",
        json!({"id":second,"intent":"separate-b","mode":"new_tab"}),
    )
    .expect("second");
    let mut error = None;
    for _ in quickthorn_testkit::tries() {
        if let Err(e) = f.ws.folder_open_result("separate-b") {
            error = Some(e);
            break;
        }
        if f.vfs.fault_reports()[0].calls_seen == 2 {
            break;
        }
        std::thread::yield_now();
    }
    gate.release();
    assert!(
        error.is_none(),
        "each favorite keeps its own activation receipt: {error:?}"
    );
    let a = settle(&mut f.ws, a);
    let b = settle(&mut f.ws, b);
    assert_eq!(a["resolution"]["source"]["id"], first);
    assert_eq!(b["resolution"]["source"]["id"], second);
    assert_eq!(a["intent"], "separate-a");
    assert_eq!(b["intent"], "separate-b");
    assert_eq!(f.ws.column(PaneSide::Left).tabs().len(), 3);
}

// GROUP4 R2: use the public JSON protocol so missing wire shapes fail at runtime.
fn group_status(
    ws: &mut Workspace,
    intent: &str,
    generation: u64,
) -> Result<Value, quickthorn_api::ApiError> {
    let q = serde_json::from_value(
        json!({"GroupOpenStatus":{"intent":intent,"generation":generation}}),
    )
    .expect("group status protocol");
    quickthorn_core::handle_query(
        Some(ws),
        &quickthorn_core::build_registry().expect("registry"),
        &quickthorn_core::default_keymap().expect("keymap"),
        q,
    )
    .map(|r| json!(r)["GroupOpenStatus"].clone())
}
fn prepare_group(
    ws: &mut Workspace,
    group: &str,
    intent: &str,
    generation: u64,
) -> Result<quickthorn_core::FavoriteActivation, quickthorn_core::CoreError> {
    ws.prepare_favorite_activation_command(
        &quickthorn_core::build_registry().expect("registry"),
        "hotlist.open_group",
        &json!({"group_id":group,"intent":intent,"generation":generation}),
    )
    .map(|p| p.expect("group preparation"))
}
#[test]
fn group4_r2_dynamic_identity_is_required_before_native_work_but_legacy_literals_open() {
    let mut f = fixture();
    let group = review_group(&mut f);
    add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    let before = f.ws.session_snapshot();
    let e = exec(&mut f.ws, "hotlist.open_group", json!({"group_id":group}))
        .expect_err("dynamic group needs caller identity");
    assert_eq!(e.kind, quickthorn_api::ApiErrorKind::InvalidArguments);
    assert!(f.env.calls().is_empty());
    assert_eq!(f.ws.session_snapshot(), before);
    let mut f = fixture();
    let group = review_group(&mut f);
    add(&mut f, folder(local("one")), Some(&group));
    exec(&mut f.ws, "hotlist.open_group", json!({"group_id":group})).expect("legacy literal group");
    assert_eq!(
        f.ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("one")
    );
}
#[test]
fn group4_r2_generations_drop_cancel_and_exact_terminal_expiry_do_no_extra_work() {
    let mut f = fixture();
    let group = review_group(&mut f);
    add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    let before = f.ws.session_snapshot();
    let old = prepare_group(&mut f.ws, &group, "group-owner", 2).expect("accepted");
    assert_eq!(
        group_status(&mut f.ws, "group-owner", 2).expect("pending")["status"],
        "pending"
    );
    for generation in [0, 1, 2] {
        let e = prepare_group(&mut f.ws, &group, "group-owner", generation)
            .err()
            .expect("repeated generation refused");
        assert_eq!(
            quickthorn_api::ApiError::from(e).kind,
            quickthorn_api::ApiErrorKind::InvalidArguments
        );
    }
    let e = prepare_group(&mut f.ws, "different-group", "group-owner", 2)
        .err()
        .expect("different args never attach to accepted generation");
    assert_eq!(
        quickthorn_api::ApiError::from(e).kind,
        quickthorn_api::ApiErrorKind::InvalidArguments
    );
    let newer = prepare_group(&mut f.ws, &group, "group-owner", 3).expect("supersedes");
    let cancelled = group_status(&mut f.ws, "group-owner", 2).expect("old exact cancelled");
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(
        cancelled["error"]["kind"]["DynamicTarget"]["error"]["kind"],
        "cancelled"
    );
    drop(old);
    drop(newer);
    assert_eq!(
        group_status(&mut f.ws, "group-owner", 3).expect("drop settles")["status"],
        "cancelled"
    );
    assert_eq!(f.ws.session_snapshot(), before);
    assert!(f.env.calls().is_empty());
    for n in 0..32 {
        let prepared =
            prepare_group(&mut f.ws, &group, &format!("retained-{n}"), 1).expect("prepare");
        drop(prepared);
        assert_eq!(
            group_status(&mut f.ws, &format!("retained-{n}"), 1).expect("retained")["status"],
            "cancelled"
        );
    }
    let e = group_status(&mut f.ws, "group-owner", 3).expect_err("expired exact");
    assert!(
        matches!(e.kind, quickthorn_api::ApiErrorKind::DynamicTarget { error } if matches!(*error, quickthorn_api::DynamicTargetError::ResolutionExpired { generation:3, .. }))
    );
    assert!(f.env.calls().is_empty());
}
#[test]
fn group4_r2_completion_stale_and_failed_observations_are_honest_and_reexecute_refuses() {
    for mode in ["success", "stale", "failure"] {
        let mut f = fixture();
        let group = review_group(&mut f);
        add(
            &mut f,
            folder(template(if mode == "failure" {
                "{env:ABSENT}"
            } else {
                "{env:ROOT}"
            })),
            Some(&group),
        );
        let prepared = prepare_group(&mut f.ws, &group, "terminal-owner", 1).expect("prepare");
        let outcome = prepared.perform();
        if mode == "stale" {
            f.ws.navigate(PaneSide::Left, path("two"))
                .expect("stale source");
        }
        let result = f.ws.finish_favorite_activation(outcome);
        let observed = group_status(&mut f.ws, "terminal-owner", 1).expect("terminal");
        assert_eq!(observed["status"], "complete");
        assert_eq!(observed["result"].is_object(), mode == "success");
        assert_eq!(observed["error"].is_object(), mode != "success");
        if mode == "success" {
            assert!(result.is_ok());
            assert_eq!(
                f.ws.column(PaneSide::Left)
                    .active()
                    .file()
                    .expect("arrival")
                    .path(),
                &path("one")
            );
        }
        if mode == "stale" {
            assert_eq!(observed["error"]["kind"], "FolderTargetStale");
        }
        if mode == "failure" {
            assert!(observed["error"]["kind"]["GroupNothingOpened"].is_object());
        }
        let before = f.ws.session_snapshot();
        let calls = f.env.calls();
        let e = exec(
            &mut f.ws,
            "hotlist.open_group",
            json!({"group_id":group,"intent":"terminal-owner","generation":1}),
        )
        .expect_err("already accepted generation");
        assert_eq!(e.kind, quickthorn_api::ApiErrorKind::InvalidArguments);
        assert_eq!(f.ws.session_snapshot(), before);
        assert_eq!(f.env.calls(), calls);
    }
}

#[test]
fn group4_r2_maximum_public_intent_keeps_core_owned_entry_intents_bounded() {
    let mut f = fixture();
    let group = review_group(&mut f);
    add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    let intent = "g".repeat(128);
    let result = exec(
        &mut f.ws,
        "hotlist.open_group",
        json!({"group_id":group,"intent":intent,"generation":7}),
    )
    .expect("maximal intent");
    let resolution = &result["GroupOpen"]["entries"][0]["resolution"];
    assert!(resolution["intent"].as_str().expect("child intent").len() <= 128);
    assert_eq!(resolution["generation"], 7);
    assert_eq!(
        group_status(&mut f.ws, &intent, 7).expect("exact group")["result"],
        result["GroupOpen"]
    );
}

#[test]
fn group4_r2_evicted_cancelled_group_cannot_reappear_on_late_finish() {
    let mut f = fixture();
    let group = review_group(&mut f);
    add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    let gate = Arc::new(NativeGate::default());
    f.ws.set_env_lookup(gate.clone());
    let old = prepare_group(&mut f.ws, &group, "late-group", 1).expect("prepare");
    let worker = std::thread::spawn(move || old.perform());
    gate.wait();
    exec(&mut f.ws, "folders.cancel", json!({"intent":"late-group"})).expect("cancel");
    for n in 0..32 {
        let p = prepare_group(&mut f.ws, &group, &format!("evict-{n}"), 1).expect("prepare churn");
        drop(p);
        group_status(&mut f.ws, &format!("evict-{n}"), 1).expect("drop published");
    }
    let before = f.ws.session_snapshot();
    assert!(group_status(&mut f.ws, "late-group", 1).is_err());
    gate.release();
    f.ws.finish_favorite_activation(worker.join().expect("worker"))
        .expect_err("late cancelled");
    let error = group_status(&mut f.ws, "late-group", 1).expect_err("late cannot reinsert");
    assert!(
        matches!(error.kind, quickthorn_api::ApiErrorKind::DynamicTarget { error } if matches!(*error,quickthorn_api::DynamicTargetError::ResolutionExpired { .. }))
    );
    assert_eq!(f.ws.session_snapshot(), before);
}

#[test]
fn group4_r2_skipped_dynamic_pair_still_requires_a_public_group_identity() {
    let mut f = fixture();
    let group = review_group(&mut f);
    add(&mut f, folder(local("one")), Some(&group));
    add(
        &mut f,
        json!({"kind":"pair","left":template("{env:ROOT}"),"right":local("two")}),
        Some(&group),
    );
    let before = f.ws.session_snapshot();
    let e = exec(&mut f.ws, "hotlist.open_group", json!({"group_id":group}))
        .expect_err("dynamic-containing group requires intent even when pair is skipped");
    assert_eq!(e.kind, quickthorn_api::ApiErrorKind::InvalidArguments);
    assert!(f.env.calls().is_empty());
    assert_eq!(f.ws.session_snapshot(), before);
}
#[test]
fn group4_r2_panicking_native_work_settles_status_and_does_not_leak_physical_permits() {
    struct Panics;
    impl quickthorn_core::EnvLookup for Panics {
        fn var_os(&self, _: &str) -> Option<std::ffi::OsString> {
            panic!("injected native input panic")
        }
    }
    let mut f = fixture();
    let group = review_group(&mut f);
    add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    f.ws.set_env_lookup(Arc::new(Panics));
    let before = f.ws.session_snapshot();
    for n in 0..9 {
        let intent = format!("panic-group-{n}");
        let p = prepare_group(&mut f.ws, &group, &intent, 1).expect("admission after prior panic");
        assert_eq!(p.intent(), intent);
        assert_eq!(p.generation(), 1);
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.perform())).is_err());
        let observed = group_status(&mut f.ws, &intent, 1).expect("panic settles");
        assert_eq!(observed["status"], "cancelled");
        assert_eq!(
            observed["error"]["kind"]["DynamicTarget"]["error"]["kind"],
            "cancelled"
        );
    }
    assert_eq!(f.ws.session_snapshot(), before);
}
#[test]
fn group4_r2_dropped_performed_outcome_and_changed_routing_have_terminal_observations() {
    let mut f = fixture();
    let group = review_group(&mut f);
    add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    let p = prepare_group(&mut f.ws, &group, "dropped-outcome", 1).expect("prepare");
    let before = f.ws.session_snapshot();
    drop(p.perform());
    assert_eq!(
        group_status(&mut f.ws, "dropped-outcome", 1).expect("dropped")["status"],
        "cancelled"
    );
    assert_eq!(f.ws.session_snapshot(), before);
    let p = prepare_group(&mut f.ws, &group, "routing-stale", 1).expect("prepare");
    let outcome = p.perform();
    f.ws.mounted_provider().mount(path("one"), f.vfs.clone());
    f.ws.finish_favorite_activation(outcome)
        .expect_err("routing stale");
    assert_eq!(
        group_status(&mut f.ws, "routing-stale", 1).expect("stale")["error"]["kind"],
        "FolderTargetStale"
    );
    assert_eq!(f.ws.session_snapshot(), before);
}

#[test]
fn group4_r2_real_destination_preflight_progress_resets_the_shared_stall_clock() {
    use quickthorn_vfs::VfsProvider;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    struct AdvanceFirstMetadata {
        fake: Arc<FakeVfs>,
        target: VPath,
        calls: AtomicUsize,
    }
    impl VfsProvider for AdvanceFirstMetadata {
        fn kind(&self) -> ProviderKind {
            ProviderKind::Local
        }
        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            quickthorn_vfs::Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.fake.capabilities()
            }
        }
        fn list(
            &self,
            p: &VPath,
            o: quickthorn_vfs::ListOptions,
        ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
            self.fake.list(p, o)
        }
        fn metadata(
            &self,
            p: &VPath,
        ) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
            let result = self.fake.metadata(p);
            if p == &self.target && self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.fake.clock().advance(Duration::from_secs(100));
            }
            result
        }
    }
    struct Release(quickthorn_testkit::HangGate);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let mut f = fixture();
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(AdvanceFirstMetadata {
            fake: f.vfs.clone(),
            target: path("one"),
            calls: AtomicUsize::new(0),
        }),
    );
    let mut ws = Workspace::new_with_clock(
        mounts,
        path("source"),
        path("other"),
        Arc::new(f.vfs.clock()),
    )
    .expect("clocked workspace");
    ws.attach_hotlist_store(f.store.clone()).expect("store");
    ws.set_env_lookup(f.env.clone());
    f.ws = ws;
    let group = review_group(&mut f);
    add(&mut f, folder(template("{env:ROOT}")), Some(&group));
    let (fault, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::Metadata);
    f.vfs.schedule(fault.on_path(&path("one")).after_calls(1));
    let _release = Release(gate.clone());
    let p = prepare_group(&mut f.ws, &group, "preflight-progress", 1).expect("prepare");
    let worker = std::thread::spawn(move || p.perform());
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "second real destination metadata call must block"
    );
    assert_eq!(
        group_status(&mut f.ws, "preflight-progress", 1).expect("pending")["progress"],
        "normal",
        "the first real metadata result just advanced time by 100 seconds"
    );
    f.vfs.clock().advance(Duration::from_millis(500));
    assert_eq!(
        group_status(&mut f.ws, "preflight-progress", 1).expect("slow")["progress"],
        "slow"
    );
    exec(
        &mut f.ws,
        "folders.cancel",
        json!({"intent":"preflight-progress"}),
    )
    .expect("cancel");
    gate.release();
    f.ws.finish_favorite_activation(worker.join().expect("worker"))
        .expect_err("cancelled");
    assert_eq!(f.ws.column(PaneSide::Left).tabs().len(), 1);
}

#[test]
#[cfg(any(windows, unix))]
fn group4_r1_legacy_literal_pair_and_group_keep_their_stored_target_budget() {
    use quickthorn_vfs::VfsProvider;
    for group_mode in [false, true] {
        let mut f = fixture();
        let child = "x".repeat(if cfg!(windows) { 30 } else { 60 });
        let mut target = path("one");
        let mut native = std::ffi::OsString::from(if cfg!(windows) {
            "C:/activation/one"
        } else {
            "/activation/one"
        });
        for _ in 0..600 {
            target.push(child.clone().into());
            native.push("/");
            native.push(&child);
            f.vfs.mkdir(&target).expect("literal directory");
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
        assert!(
            bytes > 32768,
            "the dynamic-only native budget must distinguish this fixture"
        );
        let target_wire = json!(favorite_local_target(&target));
        assert!(
            serde_json::to_vec(&target_wire)
                .expect("literal json")
                .len()
                <= 65536
        );
        let group = group_mode.then(|| review_group(&mut f));
        let place = if group_mode {
            folder(target_wire.clone())
        } else {
            json!({"kind":"pair","left":target_wire,"right":local("two")})
        };
        let id = add(&mut f, place, group.as_deref());
        if let Some(group) = group {
            exec(&mut f.ws, "hotlist.open_group", json!({"group_id":group}))
                .expect("legacy literal group");
        } else {
            exec(&mut f.ws, "hotlist.go", json!({"id":id})).expect("legacy literal pair");
        }
        assert_eq!(
            f.ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("arrival")
                .path(),
            &target
        );
        assert!(f.env.calls().is_empty());
    }
}
