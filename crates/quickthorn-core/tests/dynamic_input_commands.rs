//! Task 5.2: shipping explicit input converts syntax without resolving on Save.
#![allow(clippy::expect_used)]
use quickthorn_api::{Command, FavoriteMutation, FavoriteRecord};
use quickthorn_core::{FavoriteStore, LocalDateError, Workspace};
use quickthorn_testkit::{
    FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs, FaultRule, OpKind,
};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn native(name: &str) -> String {
    if cfg!(windows) {
        format!("%{name}%")
    } else {
        format!("${name}")
    }
}
fn template(text: &str) -> Value {
    json!({"kind":"template","template":text})
}
fn record(id: &str, target: Value) -> Value {
    json!({"id":id,"name":id,"target":target})
}
struct Fx {
    ws: Mutex<Workspace>,
    store: FavoriteStore,
    env: Arc<FakeEnvLookup>,
    folders: Arc<FakeKnownFolders>,
    calendar: Arc<FakeLocalCalendar>,
    vfs: Arc<FakeVfs>,
    _dir: tempfile::TempDir,
}
fn fixture() -> Fx {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/source").expect("source"),
        VPath::parse("/other").expect("other"),
    )
    .expect("workspace");
    for pane in [
        quickthorn_api::PaneSide::Left,
        quickthorn_api::PaneSide::Right,
    ] {
        let session = ws.column(pane).active().file().expect("file").session();
        let until = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    for op in [OpKind::Metadata, OpKind::List, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let dir = tempfile::tempdir().expect("dir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("attach");
    let env = Arc::new(FakeEnvLookup::default());
    let folders = Arc::new(FakeKnownFolders::default());
    let calendar = Arc::new(FakeLocalCalendar::new(Err(LocalDateError::Unavailable)));
    ws.set_env_lookup(env.clone());
    ws.set_known_folders(folders.clone());
    ws.set_local_calendar(calendar.clone());
    Fx {
        ws: Mutex::new(ws),
        store,
        env,
        folders,
        calendar,
        vfs,
        _dir: dir,
    }
}
impl Fx {
    // The shipping host's lock boundary: prepare, release, perform, finish.
    fn execute(&self, id: &str, args: Value) -> Result<(), quickthorn_core::CoreError> {
        let registry = quickthorn_core::build_registry().expect("registry");
        let write = self
            .ws
            .lock()
            .expect("lock")
            .prepare_favorite_command(&registry, id, &args)?
            .expect("write owner");
        assert!(
            self.ws.try_lock().is_ok(),
            "perform runs outside workspace lock"
        );
        let outcome = write.perform();
        self.ws
            .lock()
            .expect("lock")
            .finish_favorite_write(outcome)?;
        Ok(())
    }
    fn revision(&self) -> String {
        self.store.load().expect("store").revision()
    }
    fn saved(&self, id: &str) -> Value {
        let snapshot = FavoriteStore::at(self.store.path())
            .load()
            .expect("fresh canonical load");
        json!(snapshot.get_id(id).expect("saved record"))
    }
    fn no_resolution(&self) {
        assert!(self.env.calls().is_empty());
        assert!(self.folders.calls().is_empty());
        assert_eq!(self.calendar.calls(), 0);
        assert_eq!(
            self.ws
                .lock()
                .expect("lock")
                .dynamic_resolution_work_started(),
            0
        );
        assert!(self
            .vfs
            .fault_reports()
            .iter()
            .all(|report| report.calls_seen == 0));
    }
}

#[test]
fn default_add_and_edit_convert_even_empty_or_unset_inputs_without_lookup() {
    let f = fixture();
    f.env.set("EMPTY", Some("".into()));
    for name in ["UNSET", "EMPTY"] {
        let raw = format!("{}/Reports/{{yyyy}}", native(name));
        f.execute(
            "hotlist.add",
            json!({"record":record(name, template(&raw))}),
        )
        .expect("valid native input saves");
        assert_eq!(
            f.saved(name)["target"],
            template(&format!("{{env:{name}}}/Reports/{{yyyy}}"))
        );
        let changed = format!("{}/Edited/{{mm}}", native(name));
        f.execute("hotlist.edit", json!({"expected_revision":f.revision(),"mutation":{"kind":"edit","record":record(name, template(&changed))}})).expect("edit converts");
        assert_eq!(
            f.saved(name)["target"],
            template(&format!("{{env:{name}}}/Edited/{{mm}}"))
        );
    }
    f.no_resolution();
}

#[test]
fn literal_choice_and_loaded_metadata_edits_never_reinterpret_native_forms() {
    let f = fixture();
    let raw = format!("{{home}}/{}/{{yyyy}}", native("INERT"));
    f.execute(
        "hotlist.add",
        json!({"native_variables":"literal","record":record("literal", template(&raw))}),
    )
    .expect("literal input");
    assert_eq!(f.saved("literal")["target"], template(&raw));
    let mut edit = f.saved("literal");
    edit["name"] = json!("Renamed");
    edit["target"]["view"] = json!({"hidden":"show"});
    f.execute(
        "hotlist.edit",
        json!({"expected_revision":f.revision(),"mutation":{"kind":"edit","record":edit}}),
    )
    .expect("metadata only");
    assert_eq!(f.saved("literal")["target"]["template"], raw);
    assert_eq!(f.saved("literal")["name"], "Renamed");
    assert_eq!(
        f.saved("literal")["target"]["view"],
        json!({"hidden":"show"})
    );
    let changed = format!("{{home}}/{}/{{mm}}", native("STILL_INERT"));
    f.execute("hotlist.edit", json!({"native_variables":"literal","expected_revision":f.revision(),"mutation":{"kind":"edit","record":record("literal", template(&changed))}})).expect("explicit literal edit");
    assert_eq!(f.saved("literal")["target"], template(&changed));
    f.execute("hotlist.refresh", Value::Null)
        .expect("reload canonical");
    let mut loaded = f.saved("literal");
    loaded["alias"] = json!("inert");
    f.execute(
        "hotlist.edit",
        json!({"expected_revision":f.revision(),"mutation":{"kind":"edit","record":loaded}}),
    )
    .expect("loaded canonical metadata");
    assert_eq!(f.saved("literal")["target"], template(&changed));
    assert_eq!(f.saved("literal")["alias"], "inert");
    f.no_resolution();
}

#[test]
fn pair_input_converts_each_changed_target_but_preserves_untouched_sides_and_views() {
    let f = fixture();
    let old = format!("{{home}}/{}/{{yyyy}}", native("OLD"));
    let pair = json!({"id":"pair","name":"Pair","kind":"pair","left":template(&old),"right":template(&old)});
    f.execute(
        "hotlist.add",
        json!({"expected_revision":f.revision(),"native_variables":"literal","record":pair}),
    )
    .expect("literal pair");
    let mut pair = f.saved("pair");
    let untouched = pair["right"].clone();
    pair["left"] = template(&format!("{}/Changed/{{dd}}", native("NEW")));
    pair["left"]["view"] = json!({"hidden":"show"});
    f.execute(
        "hotlist.edit",
        json!({"expected_revision":f.revision(),"mutation":{"kind":"edit","record":pair}}),
    )
    .expect("one changed side");
    let saved = f.saved("pair");
    assert_eq!(saved["left"]["template"], "{env:NEW}/Changed/{dd}");
    assert_eq!(saved["left"]["view"], json!({"hidden":"show"}));
    assert_eq!(saved["right"], untouched);
    // Add through the general mutation owner, used by Rust callers.
    let args = serde_json::from_value(json!({"expected_revision":f.revision(),"mutation":{"kind":"add","record":record("mutation-add",template(&format!("{}/{{yyyy}}",native("NEW"))))}})).expect("args");
    let mut ws = f.ws.lock().expect("lock");
    ws.hotlist_mutate(args).expect("mutation add");
    drop(ws);
    assert_eq!(
        f.saved("mutation-add")["target"],
        template("{env:NEW}/{yyyy}")
    );
    f.no_resolution();
}

#[test]
fn invalid_converted_input_and_typed_remote_slash_leave_disk_and_live_cache_unchanged() {
    let f = fixture();
    f.execute(
        "hotlist.add",
        json!({"record":record("kept",template("{home}/kept"))}),
    )
    .expect("baseline");
    let before = std::fs::read(f.store.path()).expect("bytes");
    let live =
        f.ws.lock()
            .expect("lock")
            .hotlist_window(0, 50, None)
            .expect("live");
    for target in [
        template(&format!("{}/{{YYYY}}", native("UNSET"))),
        json!({"kind":"remote_template","connection_id":"server-a","template":"/logs/{yyyy}"}),
        json!({"kind":"remote_template","connection_id":"server-a","template":"logs/{env:ROOT}"}),
    ] {
        let error = f
            .execute("hotlist.add", json!({"record":record("bad",target)}))
            .expect_err("typed refusal");
        assert!(json!(quickthorn_api::ApiError::from(error))["kind"]["DynamicTarget"].is_object());
        assert_eq!(
            std::fs::read(f.store.path()).expect("unchanged disk"),
            before
        );
        assert_eq!(
            f.ws.lock()
                .expect("lock")
                .hotlist_window(0, 50, None)
                .expect("live"),
            live
        );
    }
    // The explicit editor/draft preparation seam visibly strips one slash.
    let draft = quickthorn_core::prepare_dynamic_template_input(
        "/logs/{yyyy}",
        quickthorn_core::TemplateScope::Remote,
        Default::default(),
        f.env.as_ref(),
    )
    .expect("editor input");
    assert_eq!(draft.template.canonical_text(), "logs/{yyyy}");
    f.no_resolution();
}

#[test]
fn ordinary_records_add_current_and_non_input_mutations_preserve_their_contracts() {
    let f = fixture();
    let target =
        json!({"kind":"local","segments":[{"kind":"text","value":"%ROOT%${ROOT}{GUID}@alias"}]});
    f.execute(
        "hotlist.add",
        json!({"record":record("ordinary", target.clone())}),
    )
    .expect("ordinary literal");
    assert_eq!(f.saved("ordinary")["target"], target);
    let count = f.store.load().expect("store").entries().len();
    let registry = quickthorn_core::build_registry().expect("registry");
    quickthorn_core::handle_command(
        &mut f.ws.lock().expect("lock"),
        &registry,
        Command::Execute {
            id: "hotlist.add".into(),
            args: Value::Null,
            binding_chord: None,
        },
    )
    .expect("Add current");
    assert_eq!(f.store.load().expect("store").entries().len(), count + 1);
    assert!(f.store.load().expect("store").entries().iter().all(|r| !r
        .place
        .targets()
        .any(|t| matches!(t.target, quickthorn_api::FavoriteTarget::Template { .. }))));
    let before = std::fs::read(f.store.path()).expect("bytes");
    let err = f.execute("hotlist.remove", json!({"native_variables":"literal","expected_revision":f.revision(),"mutation":{"kind":"remove","id":"ordinary"}})).expect_err("policy only Add/Edit");
    assert!(matches!(
        err,
        quickthorn_core::CoreError::InvalidArguments { .. }
    ));
    assert_eq!(std::fs::read(f.store.path()).expect("unchanged"), before);
    f.no_resolution();
}

#[test]
fn canonical_store_loading_is_inert_even_when_input_default_would_convert() {
    let f = fixture();
    let raw = format!("{{home}}/{}/{{yyyy}}", native("LOADED"));
    let record: FavoriteRecord =
        serde_json::from_value(record("loaded", template(&raw))).expect("record");
    f.store
        .mutate(None, FavoriteMutation::Add { record })
        .expect("canonical store");
    f.execute("hotlist.refresh", Value::Null).expect("hydrate");
    let mut edit = f.saved("loaded");
    edit["name"] = json!("Renamed loaded record");
    f.execute(
        "hotlist.edit",
        json!({"expected_revision":f.revision(),"mutation":{"kind":"edit","record":edit}}),
    )
    .expect("edit loaded canonical");
    assert_eq!(f.saved("loaded")["target"], template(&raw));
    assert_eq!(f.saved("loaded")["name"], "Renamed loaded record");
    f.no_resolution();
}

#[test]
fn remote_add_edit_and_pair_input_keep_the_canonical_wire_boundary() {
    let f = fixture();
    let connections = quickthorn_core::ConnectionStore::at(f._dir.path().join("connections.toml"));
    let connection = connections
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Server".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "example.invalid".into(),
            port: 22,
            username: "user".into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("saved connection");
    f.ws.lock().expect("lock").set_connection_store(connections);
    let remote = |text: &str| json!({"kind":"remote_template","connection_id":connection.id,"template":text});
    f.execute(
        "hotlist.add",
        json!({"record":record("remote",remote("logs/{yyyy}"))}),
    )
    .expect("canonical remote add");
    f.execute("hotlist.edit",json!({"expected_revision":f.revision(),"mutation":{"kind":"edit","record":record("remote",remote("logs/{yyyy-mm-dd}"))}})).expect("canonical remote edit");
    assert_eq!(f.saved("remote")["target"], remote("logs/{yyyy-mm-dd}"));
    let bytes = std::fs::read(f.store.path()).expect("bytes");
    for policy in ["convert", "literal"] {
        let error=f.execute("hotlist.edit",json!({"native_variables":policy,"expected_revision":f.revision(),"mutation":{"kind":"edit","record":record("remote",remote("/logs/{yyyy}"))}})).expect_err("typed remote slash is not editor input");
        assert_eq!(
            json!(quickthorn_api::ApiError::from(error))["kind"]["DynamicTarget"]["error"]
                ["problem"],
            "invalid_remote_path"
        );
        assert_eq!(std::fs::read(f.store.path()).expect("bytes"), bytes);
    }
    let raw = format!("{}/{{yyyy}}", native("PAIR_BASE"));
    f.execute("hotlist.add",json!({"expected_revision":f.revision(),"record":{"id":"dynamic-pair","name":"Dynamic pair","kind":"pair","left":template(&raw),"right":remote("logs/{yyyy}")}})).expect("mixed pair add");
    assert_eq!(
        f.saved("dynamic-pair")["left"],
        template("{env:PAIR_BASE}/{yyyy}")
    );
    assert_eq!(f.saved("dynamic-pair")["right"], remote("logs/{yyyy}"));
    f.no_resolution();
}
