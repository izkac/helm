//! Task 4.4: exercise the real wire decoder, dispatch and shared folder-work owner.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{PaneSide, Query, QueryResult};
use quickthorn_core::{EnvLookup, Workspace};
use quickthorn_testkit::{FakeEnvLookup, FakeLocalCalendar, FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

fn native(s: &str) -> String {
    format!(
        "{}{s}",
        if cfg!(windows) {
            "C:/async/"
        } else {
            "/async/"
        }
    )
}
fn path(s: &str) -> VPath {
    VPath::from_os_path(std::path::Path::new(&native(s))).expect("path")
}
// FakeVfs intentionally omits mtimes. Keep its real faults/counters/stream,
// supplying only deterministic timestamps needed by newest selection.
struct Timestamped(Arc<FakeVfs>);
impl quickthorn_vfs::VfsProvider for Timestamped {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            list: true,
            metadata: true,
            ..Default::default()
        }
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn list(
        &self,
        p: &VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
        let stream = self.0.list(p, o)?;
        Ok(quickthorn_vfs::ListingStream::from_iter(stream.map(|r| {
            r.map(|mut e| {
                e.metadata.mtime = Some(if e.name.display().ends_with('b') {
                    2
                } else {
                    1
                });
                e
            })
        })))
    }
    fn metadata(&self, p: &VPath) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
        self.0.metadata(p)
    }
}
fn fixture() -> (Workspace, Arc<FakeVfs>) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(&path("source").display())
            .dir(&path("other").display())
            .dir(&path("builds").display())
            .dir(&path("builds/release-a").display())
            .dir(&path("builds/release-b").display())
            .file(&path("source/.git").display(), 0)
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(Timestamped(vfs.clone())));
    let mut ws =
        Workspace::new_with_clock(mounts, path("source"), path("other"), Arc::new(vfs.clock()))
            .expect("workspace");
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
    ws.set_local_calendar(Arc::new(FakeLocalCalendar::new(
        quickthorn_core::LocalDate::new(2026, 11, 5),
    )));
    (ws, vfs)
}
fn query(ws: Option<&mut Workspace>, value: Value) -> Result<Value, quickthorn_api::ApiError> {
    let q: Query = serde_json::from_value(value).expect("frozen resolve queries must decode");
    quickthorn_core::handle_query(
        ws,
        &quickthorn_core::build_registry().expect("registry"),
        &quickthorn_core::default_keymap().expect("keymap"),
        q,
    )
    .map(|r| serde_json::to_value(r).expect("result")["FavoriteTargetResolution"].clone())
}
fn args(ws: &Workspace, intent: &str, generation: u64, template: &str, fs: bool) -> Value {
    json!({"source":{"kind":"draft","target":{"kind":"template","template":template}},"context":ws.capture_folder_context(None),"intent":intent,"generation":generation,"allow_filesystem":fs})
}
fn begin(ws: &mut Workspace, args: Value) -> Result<Value, quickthorn_api::ApiError> {
    query(Some(ws), json!({"ResolveFavoriteTarget":{"query":args}}))
}
fn status(
    ws: &mut Workspace,
    intent: &str,
    generation: u64,
) -> Result<Value, quickthorn_api::ApiError> {
    query(
        Some(ws),
        json!({"FavoriteTargetResolution":{"intent":intent,"generation":generation}}),
    )
}
fn finish(ws: &mut Workspace, intent: &str, generation: u64) -> Value {
    for _ in quickthorn_testkit::tries() {
        let r = status(ws, intent, generation).expect("status");
        if r["status"] != "pending" {
            return r;
        }
        std::thread::yield_now();
    }
    panic!("worker did not finish")
}
fn error_kind(r: &Value) -> &Value {
    &r["outcome"]["error"]["kind"]
}

#[test]
fn group4_r3_actual_catalogue_repo_route_is_virtual_and_explicit_local_override_still_works() {
    let (mut ws, vfs) = fixture();
    ws.navigate_route(
        PaneSide::Left,
        quickthorn_api::PaneRoute::Network {
            view: quickthorn_api::NetworkRouteView::SavedConnected,
            filter: String::new(),
            cursor: None,
        },
    )
    .expect("catalogue route");
    for op in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let before = ws.session_snapshot();
    let input = args(&ws, "actual-catalogue", 1, "{repo}", true);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "actual-catalogue", 1);
    assert_eq!(
        error_kind(&r)["DynamicTarget"]["error"],
        json!({"kind":"unsupported_location","cause":"virtual"})
    );
    assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
    assert_eq!(before, ws.session_snapshot());
    let mut input = args(&ws, "catalogue-override", 1, "{repo}", true);
    input["current_folder"] = json!(quickthorn_core::favorite_local_target(&path("source")));
    begin(&mut ws, input).expect("explicit override");
    let r = finish(&mut ws, "catalogue-override", 1);
    assert_eq!(
        r["outcome"]["destination"]["target"],
        json!(quickthorn_core::favorite_local_target(&path("source")))
    );
    assert!(
        vfs.fault_reports().iter().any(|r| r.calls_seen > 0),
        "successful override calibrates real probes"
    );
    assert_eq!(before, ws.session_snapshot());
}
fn cancel(ws: &mut Workspace, intent: &str) {
    let command =
        serde_json::from_value(json!({"Execute":{"id":"folders.cancel","args":{"intent":intent}}}))
            .expect("command");
    quickthorn_core::handle_command(
        ws,
        &quickthorn_core::build_registry().expect("registry"),
        command,
    )
    .expect("cancel");
}
#[test]
fn dispatch_resolves_real_no_io_and_filesystem_without_workspace_effects() {
    let (mut ws, vfs) = fixture();
    let before = ws.session_snapshot();
    let env = Arc::new(FakeEnvLookup::default());
    env.set("ASYNC_ROOT", Some(native("builds").into()));
    ws.set_env_lookup(env.clone());
    for op in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let input = args(&ws, "resolve", 1, "{env:ASYNC_ROOT}/{yyyy}", false);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "resolve", 1);
    assert_eq!(r["status"], "complete");
    assert_eq!(r["class"], "no_io");
    assert_eq!(r["facts"]["local_date"], "2026-11-05");
    assert_eq!(
        r["outcome"]["destination"]["target"],
        json!(quickthorn_core::favorite_local_target(&path("builds/2026")))
    );
    assert_eq!(env.calls(), vec!["ASYNC_ROOT"]);
    assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
    let input = args(&ws, "repo", 1, "{repo}/docs", true);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "repo", 1);
    assert_eq!(
        r["outcome"]["destination"]["target"],
        json!(quickthorn_core::favorite_local_target(&path("source/docs")))
    );
    assert_eq!(
        r["facts"]["repository_root"],
        json!(quickthorn_core::favorite_local_target(&path("source")))
    );
    assert_eq!(before, ws.session_snapshot());
}
#[test]
fn needs_resolution_and_remote_preview_never_admit_provider_work() {
    let (mut ws, vfs) = fixture();
    for op in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let input = args(&ws, "needs", 1, "{repo}", false);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "needs", 1);
    assert_eq!(
        error_kind(&r)["DynamicTarget"]["error"]["kind"],
        "needs_resolution"
    );
    let mut input = args(&ws, "remote", 1, "ignored", false);
    input["source"]["target"] = json!({"kind":"remote_template","connection_id":"disconnected","template":"/logs/{yyyy-mm-dd}"});
    begin(&mut ws, input).expect("remote");
    let r = finish(&mut ws, "remote", 1);
    assert_eq!(r["canonical_template"], "logs/{yyyy-mm-dd}");
    assert_eq!(
        r["outcome"]["destination"]["target"],
        json!({"kind":"saved_connection","connection_id":"disconnected","relative_path":"logs/2026-11-05"})
    );
    assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
}
#[test]
fn draft_warnings_share_native_values_and_invalid_syntax_is_an_observation() {
    let (mut ws, _) = fixture();
    let env = Arc::new(FakeEnvLookup::default());
    ws.set_env_lookup(env.clone());
    let raw = if cfg!(windows) {
        "%ABSENT%/{env:ABSENT}"
    } else {
        "$ABSENT/{env:ABSENT}"
    };
    let input = args(&ws, "draft", 1, raw, false);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "draft", 1);
    assert_eq!(r["canonical_template"], "{env:ABSENT}/{env:ABSENT}");
    assert_eq!(
        r["warnings"],
        json!([{"kind":"undefined_variable","name":"ABSENT"}])
    );
    assert_eq!(
        error_kind(&r)["DynamicTarget"]["error"]["kind"],
        "undefined_variable"
    );
    assert_eq!(env.calls(), vec!["ABSENT"]);
    let input = args(&ws, "invalid", 1, "{YYYY}", false);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "invalid", 1);
    assert!(r.get("canonical_template").is_none());
    assert!(r.get("class").is_none());
    assert_eq!(
        error_kind(&r)["DynamicTarget"]["error"]["kind"],
        "invalid_template"
    );
}
#[test]
fn coalescing_supersession_exact_cancel_and_late_reply_are_owned() {
    let (mut ws, vfs) = fixture();
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&path("builds")));
    let input = args(&ws, "picker", 1, &native("builds/{newest:*}"), true);
    begin(&mut ws, input.clone()).expect("begin");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    begin(&mut ws, input.clone()).expect("coalesce");
    let mut changed = input.clone();
    changed["allow_filesystem"] = json!(false);
    assert_eq!(
        begin(&mut ws, changed).expect_err("different args").kind,
        quickthorn_api::ApiErrorKind::InvalidArguments
    );
    let newer = args(&ws, "picker", 2, &native("{yyyy}"), false);
    begin(&mut ws, newer).expect("newer");
    assert_eq!(
        status(&mut ws, "picker", 1).expect("old")["status"],
        "cancelled"
    );
    assert_eq!(
        begin(&mut ws, input)
            .expect_err("decreasing generation")
            .kind,
        quickthorn_api::ApiErrorKind::InvalidArguments
    );
    assert_eq!(
        finish(&mut ws, "picker", 2)["outcome"]["destination"]["target"],
        json!(quickthorn_core::favorite_local_target(&path("2026")))
    );
    gate.release();
    for _ in 0..1000 {
        ws.poll_folder_work();
        std::thread::yield_now();
    }
    assert_eq!(
        status(&mut ws, "picker", 1).expect("old")["status"],
        "cancelled"
    );
    assert_eq!(
        status(&mut ws, "picker", 2).expect("new")["status"],
        "complete"
    );
    assert_eq!(vfs.fault_reports()[0].calls_seen, 1);
}
#[test]
fn shared_eight_admission_includes_ordinary_completion_and_cancelled_workers() {
    let (mut ws, vfs) = fixture();
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&path("builds")));
    for i in 0..8 {
        let input = args(&ws, &format!("p{i}"), 1, &native("builds/{newest:*}"), true);
        begin(&mut ws, input).expect("admit");
    }
    assert!(gate.wait_until_waiting(8, Duration::from_secs(5)));
    let input = args(&ws, "ninth", 1, &native("{yyyy}"), false);
    assert!(matches!(
        begin(&mut ws, input).expect_err("busy").kind,
        quickthorn_api::ApiErrorKind::FavoriteBusy
    ));
    let complete=serde_json::from_value(json!({"intent":"ordinary","generation":1,"text":native("builds/"),"context":ws.capture_folder_context(None),"len":10})).expect("completion args");
    assert!(ws.begin_folder_completion(complete).is_err());
    for i in 0..8 {
        cancel(&mut ws, &format!("p{i}"));
        assert_eq!(
            status(&mut ws, &format!("p{i}"), 1).expect("cancel")["status"],
            "cancelled"
        );
    }
    let input = args(&ws, "still-full", 1, &native("{yyyy}"), false);
    assert!(begin(&mut ws, input).is_err());
    gate.release();
    for _ in quickthorn_testkit::tries() {
        ws.poll_folder_work();
        let input = args(&ws, "reclaimed", 1, &native("{yyyy}"), false);
        if begin(&mut ws, input).is_ok() {
            assert_eq!(finish(&mut ws, "reclaimed", 1)["status"], "complete");
            return;
        }
        std::thread::yield_now();
    }
    panic!("cancelled workers did not return permits");
}
#[test]
fn deadline_progress_never_becomes_elapsed_time_failure() {
    let (mut ws, vfs) = fixture();
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&path("builds")));
    let input = args(&ws, "slow", 1, &native("builds/{newest:*}"), true);
    begin(&mut ws, input).expect("begin");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    assert_eq!(
        status(&mut ws, "slow", 1).expect("normal")["progress"],
        "normal"
    );
    vfs.clock().advance(Duration::from_millis(500));
    assert_eq!(
        status(&mut ws, "slow", 1).expect("slow")["progress"],
        "slow"
    );
    vfs.clock().advance(Duration::from_secs(100));
    let r = status(&mut ws, "slow", 1).expect("stalled");
    assert_eq!(r["status"], "pending");
    assert_eq!(r["progress"], "stalled");
    gate.release();
    let result = finish(&mut ws, "slow", 1);
    assert_eq!(result["outcome"]["kind"], "resolved", "{result:#}");
}
struct NativeGate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}
impl NativeGate {
    fn new() -> Self {
        Self {
            state: Mutex::new((false, false)),
            changed: Condvar::new(),
        }
    }
    fn wait(&self) {
        let guard = self.state.lock().expect("lock");
        let (guard, timeout) = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(5), |s| !s.0)
            .expect("wait");
        assert!(!timeout.timed_out() && guard.0);
    }
    fn release(&self) {
        self.state.lock().expect("lock").1 = true;
        self.changed.notify_all();
    }
}
impl EnvLookup for NativeGate {
    fn var_os(&self, _: &str) -> Option<std::ffi::OsString> {
        let mut s = self.state.lock().expect("lock");
        s.0 = true;
        self.changed.notify_all();
        while !s.1 {
            s = self.changed.wait(s).expect("wait");
        }
        Some(native("base").into())
    }
}
#[test]
fn native_inputs_are_off_lock_and_original_capture_is_rechecked() {
    let (mut ws, _) = fixture();
    let gate = Arc::new(NativeGate::new());
    ws.set_env_lookup(gate.clone());
    let input = args(&ws, "native", 1, "{env:GATED}/{yyyy}", false);
    begin(&mut ws, input).expect("begin");
    gate.wait();
    // This command/query must finish while the native service is still blocked.
    let result = quickthorn_core::handle_query(
        Some(&mut ws),
        &quickthorn_core::build_registry().expect("registry"),
        &quickthorn_core::default_keymap().expect("keymap"),
        Query::Workspace,
    )
    .expect("responsive");
    assert!(matches!(result, QueryResult::Workspace(_)));
    let command = serde_json::from_value(json!({"Execute":{"id":"tab.new"}})).expect("tab command");
    quickthorn_core::handle_command(
        &mut ws,
        &quickthorn_core::build_registry().expect("registry"),
        command,
    )
    .expect("responsive dispatched new tab");
    assert_eq!(ws.column(PaneSide::Left).tabs().len(), 2);
    ws.close_tab(PaneSide::Left, 1).expect("close new tab"); // original tab remains valid despite focus churn
    gate.release();
    assert_eq!(finish(&mut ws, "native", 1)["outcome"]["kind"], "resolved");
    let gate = Arc::new(NativeGate::new());
    ws.set_env_lookup(gate.clone());
    let input = args(&ws, "stale", 1, "{env:GATED}", false);
    begin(&mut ws, input).expect("begin");
    gate.wait();
    ws.navigate(PaneSide::Left, path("other"))
        .expect("navigate original");
    gate.release();
    assert_eq!(
        error_kind(&finish(&mut ws, "stale", 1)),
        "FolderTargetStale"
    );
}
#[test]
fn exact_terminal_retention_expires_without_reanimating_old_work() {
    let (mut ws, _) = fixture();
    for generation in 0..34 {
        let input = args(&ws, "retention", generation, &native("{yyyy}"), false);
        begin(&mut ws, input).expect("begin");
        finish(&mut ws, "retention", generation);
    }
    assert!(status(&mut ws, "retention", 1).is_err());
    for generation in 2..34 {
        assert_eq!(
            status(&mut ws, "retention", generation).expect("all 32 retained results")
                ["generation"],
            generation
        );
    }
    let e =
        serde_json::to_value(status(&mut ws, "retention", 0).expect_err("expired")).expect("wire");
    assert_eq!(
        e["kind"]["DynamicTarget"]["error"],
        json!({"kind":"resolution_expired","intent":"retention","generation":0})
    );
    assert_eq!(
        status(&mut ws, "retention", 33).expect("latest")["generation"],
        33
    );
}
#[test]
fn no_workspace_is_typed_for_start_and_status() {
    let (ws, _) = fixture();
    let input = args(&ws, "none", 1, "{repo}", true);
    for q in [
        json!({"ResolveFavoriteTarget":{"query":input}}),
        json!({"FavoriteTargetResolution":{"intent":"none","generation":1}}),
    ] {
        assert!(matches!(
            query(None, q).expect_err("no workspace").kind,
            quickthorn_api::ApiErrorKind::NoWorkspace
        ));
    }
}
#[test]
fn cached_thousand_open_filter_page_and_highlight_do_zero_work_then_explicit_resolve_counts() {
    let (mut ws, vfs) = fixture();
    let dir = tempfile::tempdir().expect("store");
    let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
    let records:Vec<Value>=(0..1000).map(|i|json!({"id":format!("f{i}"),"name":format!("Project {i}"),"alias":format!("project{i}"),"target":{"kind":"template","template":if i%2==0{native(&format!("project-{i}/{{yyyy}}"))}else{native(&format!("project-{i}/{{newest:*}}"))}}})).collect();
    std::fs::write(
        store.path(),
        toml::to_string(&json!({"version":4,"revision":1,"favorite":records})).expect("toml"),
    )
    .expect("write");
    ws.attach_hotlist_store(store.clone()).expect("attach");
    let env = Arc::new(FakeEnvLookup::default());
    let folders = Arc::new(quickthorn_testkit::FakeKnownFolders::default());
    let calendar = Arc::new(FakeLocalCalendar::new(quickthorn_core::LocalDate::new(
        2026, 11, 5,
    )));
    ws.set_env_lookup(env.clone());
    ws.set_known_folders(folders.clone());
    ws.set_local_calendar(calendar.clone());
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let started = ws.dynamic_resolution_work_started();
    assert_eq!(started, 0);
    std::fs::write(store.path(), "broken [").expect("cached queries");
    let first = ws
        .folder_search(quickthorn_api::FolderSearchArgs {
            source: quickthorn_api::FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("open");
    assert_eq!(first.total, records.len() as u64);
    let highlighted = &first.rows[0];
    assert!(!highlighted.favorite_id.as_ref().expect("id").is_empty());
    let page = ws
        .folder_search(quickthorn_api::FolderSearchArgs {
            source: quickthorn_api::FolderSearchSource::Favorites,
            offset: 950,
            expected_revision: Some(first.revision),
            ..Default::default()
        })
        .expect("page");
    assert_eq!(page.rows.len(), 50);
    for text in ["project999", "project-999"] {
        let filtered = ws
            .folder_search(quickthorn_api::FolderSearchArgs {
                source: quickthorn_api::FolderSearchSource::Favorites,
                text: text.into(),
                ..Default::default()
            })
            .expect("filter");
        assert_eq!(filtered.rows.len(), 1);
        assert_eq!(filtered.rows[0].favorite_id.as_deref(), Some("f999"));
    }
    assert_eq!(ws.dynamic_resolution_work_started(), started);
    assert!(env.calls().is_empty());
    assert!(folders.calls().is_empty());
    assert_eq!(calendar.calls(), 0);
    assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
    let mut input = args(&ws, "calibrate", 1, "unused", false);
    input["source"] = json!({"kind":"favorite","id":"f0"});
    begin(&mut ws, input).expect("explicit");
    let r = finish(&mut ws, "calibrate", 1);
    assert_eq!(
        r["outcome"]["destination"]["target"],
        json!(quickthorn_core::favorite_local_target(&path(
            "project-0/2026"
        )))
    );
    assert_eq!(ws.dynamic_resolution_work_started(), started + 1);
    assert_eq!(calendar.calls(), 1);
}
#[test]
fn source_target_and_routing_revision_are_rechecked_after_real_work() {
    for change_target in [true, false] {
        let (mut ws, vfs) = fixture();
        let dir = tempfile::tempdir().expect("store");
        let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
        let document = |template: String| {
            toml::to_string(&json!({"version":4,"revision":1,"favorite":[{"id":"saved","name":"Saved","target":{"kind":"template","template":template}}]})).expect("toml")
        };
        std::fs::write(store.path(), document(native("builds/{newest:*}"))).expect("seed");
        ws.attach_hotlist_store(store.clone()).expect("attach");
        let (rule, gate) = FaultRule::hang(OpKind::List);
        vfs.schedule(rule.on_path(&path("builds")));
        let mut input = args(&ws, "saved", 1, "unused", true);
        input["source"] = json!({"kind":"favorite","id":"saved"});
        begin(&mut ws, input).expect("begin");
        assert!(gate.wait_until_entered(Duration::from_secs(5)));
        if change_target {
            std::fs::write(store.path(), document(native("different/{yyyy}"))).expect("replace");
            ws.attach_hotlist_store(store.clone()).expect("reload");
        } else {
            ws.mounted_provider()
                .mount(path("another-route"), vfs.clone());
        }
        gate.release();
        assert_eq!(
            error_kind(&finish(&mut ws, "saved", 1)),
            "FolderTargetStale"
        );
    }
}
#[test]
fn provider_failures_preserve_vfs_and_native_errors_do_not_echo_values() {
    let (mut ws, vfs) = fixture();
    vfs.schedule(
        FaultRule::fail(
            OpKind::List,
            quickthorn_vfs::VfsError::Io {
                message: "permission denied".into(),
            },
        )
        .on_path(&path("builds")),
    );
    let input = args(&ws, "denied", 1, &native("builds/{newest:*}"), true);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "denied", 1);
    assert_eq!(error_kind(&r), "Vfs", "{r:#}");
    let env = Arc::new(FakeEnvLookup::default());
    env.set("PRIVATE", Some("secret/../value".into()));
    ws.set_env_lookup(env.clone());
    let input = args(&ws, "privacy", 1, "{env:PRIVATE}", false);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "privacy", 1);
    assert_eq!(r["facts"]["variables"], json!(["PRIVATE"]));
    assert_eq!(
        error_kind(&r)["DynamicTarget"]["error"]["kind"],
        "invalid_resolved_path"
    );
    assert!(!r.to_string().contains("secret"));
    assert_eq!(env.calls(), vec!["PRIVATE"]);
}
#[test]
fn late_cancelled_worker_cannot_reanimate_evicted_generation() {
    let (mut ws, vfs) = fixture();
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&path("builds")));
    let input = args(&ws, "evicted", 1, &native("builds/{newest:*}"), true);
    begin(&mut ws, input).expect("begin");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    cancel(&mut ws, "evicted");
    for generation in 2..36 {
        let input = args(&ws, "evicted", generation, &native("{yyyy}"), false);
        begin(&mut ws, input).expect("begin");
        finish(&mut ws, "evicted", generation);
    }
    assert!(status(&mut ws, "evicted", 1).is_err());
    gate.release();
    for _ in 0..1000 {
        ws.poll_folder_work();
        std::thread::yield_now();
    }
    assert!(status(&mut ws, "evicted", 1).is_err());
    assert_eq!(
        status(&mut ws, "evicted", 35).expect("latest")["generation"],
        35
    );
}
struct ProgressStream {
    fake: Arc<FakeVfs>,
    gate: Arc<NativeGate>,
}
impl quickthorn_vfs::VfsProvider for ProgressStream {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            list: true,
            metadata: true,
            ..Default::default()
        }
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn list(
        &self,
        p: &VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
        let stream = self.fake.list(p, o)?;
        let gate = self.gate.clone();
        let clock = self.fake.clock();
        Ok(quickthorn_vfs::ListingStream::from_iter(
            stream.enumerate().map(move |(i, r)| {
                if i == 1 {
                    let _ = gate.var_os("stream boundary");
                } // first entry has landed
                clock.advance(Duration::from_secs(100));
                r.map(|mut e| {
                    e.metadata.mtime = Some(i as i64);
                    e
                })
            }),
        ))
    }
    fn metadata(&self, p: &VPath) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
        self.fake.metadata(p)
    }
}
#[test]
fn real_stream_progress_resets_stall_clock_and_elapsed_time_cannot_fail() {
    let (mut ws, vfs) = fixture();
    let gate = Arc::new(NativeGate::new());
    ws.mounted_provider().mount(
        VPath::root(),
        Arc::new(ProgressStream {
            fake: vfs.clone(),
            gate: gate.clone(),
        }),
    );
    let input = args(&ws, "stream", 1, &native("builds/{newest:*}"), true);
    begin(&mut ws, input).expect("begin");
    gate.wait();
    let r = status(&mut ws, "stream", 1).expect("progress");
    assert_eq!(r["status"], "pending");
    assert_eq!(
        r["progress"], "normal",
        "a real entry just advanced the injected clock by 100s"
    );
    gate.release();
    let r = finish(&mut ws, "stream", 1);
    assert_eq!(r["outcome"]["kind"], "resolved");
    assert_eq!(r["facts"]["newest"]["examined"], 2);
}
#[test]
fn native_cancellation_stops_at_next_input_boundary_and_retains_permit_until_return() {
    let (mut ws, _) = fixture();
    let gate = Arc::new(NativeGate::new());
    ws.set_env_lookup(gate.clone());
    let folders = Arc::new(quickthorn_testkit::FakeKnownFolders::default());
    ws.set_known_folders(folders.clone());
    // Environment warnings start before render reads the known-folder base.
    let input = args(&ws, "cancel-native", 1, "{home}/{env:GATED}", false);
    begin(&mut ws, input).expect("begin");
    gate.wait();
    cancel(&mut ws, "cancel-native");
    assert_eq!(
        status(&mut ws, "cancel-native", 1).expect("cancel")["status"],
        "cancelled"
    );
    gate.release();
    for _ in 0..1000 {
        ws.poll_folder_work();
        std::thread::yield_now();
    }
    assert!(
        folders.calls().is_empty(),
        "cancel prevents the next native lookup"
    );
}
#[test]
fn ordinary_folder_work_uses_the_same_admission_and_resolve_poll_does_not_publish_it() {
    let (mut ws, vfs) = fixture();
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&path("builds")));
    let ordinary=serde_json::from_value(json!({"destination":{"path":native("builds"),"source":"favorites"},"context":ws.capture_folder_context(None),"intent":"ordinary-open"})).expect("args");
    ws.begin_folder_open(ordinary).expect("ordinary accepted");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    for i in 0..7 {
        let input = args(
            &ws,
            &format!("shared-{i}"),
            1,
            &native("builds/{newest:*}"),
            true,
        );
        begin(&mut ws, input).expect("admit remaining seven");
    }
    assert!(gate.wait_until_waiting(8, Duration::from_secs(5)));
    let input = args(&ws, "over-limit", 1, &native("{yyyy}"), false);
    assert!(matches!(
        begin(&mut ws, input).expect_err("busy").kind,
        quickthorn_api::ApiErrorKind::FavoriteBusy
    ));
    let before = ws.session_snapshot();
    gate.release();
    for i in 0..7 {
        finish(&mut ws, &format!("shared-{i}"), 1);
    }
    assert_eq!(
        ws.session_snapshot(),
        before,
        "resolve status must not install an unrelated ready folder open"
    );
    for _ in quickthorn_testkit::tries() {
        ws.poll_folder_work();
        if ws.session_snapshot() != before {
            return;
        }
        std::thread::yield_now();
    }
    panic!("ordinary worker never published");
}
#[test]
fn network_mount_uses_cached_five_second_stall_policy_without_probing() {
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, VolumeKind,
    };
    struct Probe;
    impl DriveProbe for Probe {
        fn probe(&self) -> DriveSnapshot {
            DriveSnapshot {
                entries: vec![DriveEntry {
                    root: native("builds").into(),
                    label: "Network".into(),
                    kind: VolumeKind::Network,
                    media: MediaKind::Unknown,
                    access: DriveAccess::Reachable,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: None,
                }],
                errors: vec![],
            }
        }
    }
    let (mut ws, vfs) = fixture();
    let drives = DriveCache::new(Box::new(Probe));
    drives.read();
    ws.set_drive_cache(drives);
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&path("builds")));
    let input = args(&ws, "network", 1, &native("builds/{newest:*}"), true);
    begin(&mut ws, input).expect("begin");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    vfs.clock().advance(Duration::from_secs(1));
    assert_eq!(
        status(&mut ws, "network", 1).expect("slow")["progress"],
        "slow"
    );
    vfs.clock().advance(Duration::from_secs(4));
    assert_eq!(
        status(&mut ws, "network", 1).expect("stall")["progress"],
        "stalled"
    );
    gate.release();
    assert_eq!(finish(&mut ws, "network", 1)["outcome"]["kind"], "resolved");
}
#[test]
fn saved_pair_sides_are_required_and_store_canonical_text_is_not_converted() {
    let (mut ws, _) = fixture();
    let dir = tempfile::tempdir().expect("store");
    let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
    let stored = native(if cfg!(windows) {
        "%PRIVATE%/{yyyy}"
    } else {
        "$PRIVATE/{yyyy}"
    });
    std::fs::write(store.path(),toml::to_string(&json!({"version":4,"revision":1,"favorite":[{"id":"pair","name":"Pair","kind":"pair","left":{"kind":"template","template":stored},"right":{"kind":"template","template":native("right/{yyyy}")}}, {"id":"single","name":"Single","target":{"kind":"template","template":native("{yyyy}")}}]})).expect("toml")).expect("seed");
    ws.attach_hotlist_store(store).expect("attach");
    let env = Arc::new(FakeEnvLookup::default());
    ws.set_env_lookup(env.clone());
    for source in [
        json!({"kind":"favorite","id":"pair"}),
        json!({"kind":"favorite","id":"single","side":"left"}),
    ] {
        let mut input = args(&ws, "invalid-side", 1, "unused", false);
        input["source"] = source;
        assert!(begin(&mut ws, input).is_err());
    }
    let mut input = args(&ws, "pair-side", 1, "unused", false);
    input["source"] = json!({"kind":"favorite","id":"pair","side":"left"});
    begin(&mut ws, input).expect("side");
    let r = finish(&mut ws, "pair-side", 1);
    assert_eq!(r["canonical_template"], stored);
    assert_eq!(r["outcome"]["kind"], "resolved");
    assert!(env.calls().is_empty());
}
#[test]
fn explicit_repo_current_folder_and_nonlocal_route_are_real() {
    let (mut ws, vfs) = fixture();
    let mut input = args(&ws, "explicit-current", 1, "{repo}/docs", true);
    input["current_folder"] = json!(quickthorn_core::favorite_local_target(&path("source")));
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "explicit-current", 1);
    assert_eq!(
        r["outcome"]["destination"]["target"],
        json!(quickthorn_core::favorite_local_target(&path("source/docs")))
    );
    for (kind, cause) in [
        (ProviderKind::Sftp, "remote"),
        (ProviderKind::Archive, "archive"),
        (ProviderKind::Virtual, "virtual"),
    ] {
        ws.mounted_provider()
            .mount(path("source"), Arc::new(FakeVfs::empty().with_kind(kind)));
        for op in [OpKind::Metadata, OpKind::List] {
            vfs.schedule(FaultRule::delay(op, Duration::ZERO));
        }
        let input = args(&ws, cause, 1, "{repo}", true);
        begin(&mut ws, input).expect("begin");
        let r = finish(&mut ws, cause, 1);
        assert_eq!(
            error_kind(&r)["DynamicTarget"]["error"],
            json!({"kind":"unsupported_location","cause":cause})
        );
        assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
    }
}
#[test]
fn captured_saved_smb_route_is_remote_even_when_its_backing_provider_is_local() {
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, SmbIdentity,
        VolumeKind,
    };
    struct Probe;
    impl DriveProbe for Probe {
        fn probe(&self) -> DriveSnapshot {
            DriveSnapshot {
                entries: vec![DriveEntry {
                    root: native("source").into(),
                    label: "Saved share".into(),
                    kind: VolumeKind::Network,
                    media: MediaKind::Unknown,
                    access: DriveAccess::Reachable,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: SmbIdentity::new("nas.example", "source"),
                }],
                errors: vec![],
            }
        }
    }
    let (mut ws, vfs) = fixture();
    let drives = DriveCache::new(Box::new(Probe));
    drives.read();
    ws.set_drive_cache(drives);
    ws.navigate(PaneSide::Left, path("source"))
        .expect("enter SMB route");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    for op in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let input = args(&ws, "smb-repo", 1, "{repo}", true);
    begin(&mut ws, input).expect("begin");
    let r = finish(&mut ws, "smb-repo", 1);
    assert_eq!(
        error_kind(&r)["DynamicTarget"]["error"],
        json!({"kind":"unsupported_location","cause":"remote"})
    );
    assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
}

#[test]
fn group4_r2_status_no_workspace_and_shared_terminal_budget() {
    let registry = quickthorn_core::build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let group_query = || {
        serde_json::from_value(json!({"GroupOpenStatus":{"intent":"shared-budget","generation":1}}))
            .expect("group query protocol")
    };
    let e = quickthorn_core::handle_query(None, &registry, &keymap, group_query())
        .expect_err("NoWorkspace");
    assert_eq!(e.kind, quickthorn_api::ApiErrorKind::NoWorkspace);
    let (mut ws, vfs) = fixture();
    let dir = tempfile::tempdir().expect("dir");
    let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("store");
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: String::new(),
                    name: "group".into(),
                },
            },
        )
        .expect("group");
    let group = store.load().expect("load").groups()[0].id.clone();
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add {
                record: quickthorn_api::FavoriteRecord {
                    id: String::new(),
                    name: "target".into(),
                    place: quickthorn_api::FavoritePlace::Folder(
                        quickthorn_api::FavoritePlaceTarget {
                            target: serde_json::from_value(
                                json!({"kind":"template","template":"{repo}"}),
                            )
                            .expect("template"),
                            view: None,
                        },
                    ),
                    group_id: Some(group.clone()),
                    alias: None,
                    quick_key: None,
                },
            },
        )
        .expect("save");
    let cmd = serde_json::from_value(json!({"Execute":{"id":"hotlist.refresh","args":null}}))
        .expect("command");
    quickthorn_core::handle_command(&mut ws, &registry, cmd).expect("refresh");
    let prepared = ws
        .prepare_favorite_activation_command(
            &registry,
            "hotlist.open_group",
            &json!({"group_id":group,"intent":"shared-budget","generation":1}),
        )
        .expect("prepare")
        .expect("owner");
    drop(prepared);
    let observed = quickthorn_core::handle_query(Some(&mut ws), &registry, &keymap, group_query())
        .expect("drop cancellation");
    assert_eq!(json!(observed)["GroupOpenStatus"]["status"], "cancelled");
    for n in 0..32 {
        let intent = format!("explicit-budget-{n}");
        let a = args(&ws, &intent, 1, &native("source"), false);
        begin(&mut ws, a).expect("explicit start");
        assert_eq!(finish(&mut ws, &intent, 1)["outcome"]["kind"], "resolved");
    }
    let before = ws.session_snapshot();
    for op in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let e = quickthorn_core::handle_query(Some(&mut ws), &registry, &keymap, group_query())
        .expect_err("one shared 32 terminal owner");
    assert!(
        matches!(e.kind, quickthorn_api::ApiErrorKind::DynamicTarget { error } if matches!(*error,quickthorn_api::DynamicTargetError::ResolutionExpired { .. }))
    );
    assert_eq!(ws.session_snapshot(), before);
    assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
}
