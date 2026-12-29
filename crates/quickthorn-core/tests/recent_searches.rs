//! workspace-find-redesign 7.2: recent find criteria through the real wire
//! path — the `[find] record_recent_searches` setting
//! (`Command::UpdateSettings` / `Query::Settings`), recording on
//! `find.start`, `Query::RecentSearches`, `Query::RecentSearch` and
//! `find.recent.clear`.
//!
//! Spec: find-files "Search criteria can be saved without running" —
//! recent submitted criteria capped at 10, opt-in recording, clear and
//! disable. Every expected draft is what core's own validation makes of the
//! submitted arguments (`FindStartArgs::saved_criteria().draft()`), never a
//! hand-typed copy.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, FindCriteriaDraft, FindScope, PaneSide, Query, QueryResult,
    RecentSearchDraft, RecentSearchList, SavedSearchRootState, RECENT_SEARCHES_MAX,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, FindStartArgs, Keymap,
    ListingSession, Registry, SavedSearchStore, SettingsStore, Workspace,
    RECENT_SEARCHES_SCHEMA_VERSION,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use tempfile::TempDir;

// ------------------------------------------------------------- fixtures ---

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn fixture() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/here")
        .file_with_content("/here/a.txt", b"alpha".to_vec())
        .dir("/here/sub")
        .dir("/elsewhere")
        .dir("/elsewhere/deep")
        .file_with_content("/elsewhere/one.log", b"first hit".to_vec())
        .file_with_content("/elsewhere/deep/two.log", b"second hit".to_vec())
        .build()
}

fn wait_listing(session: &ListingSession) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

/// What a recorded submission must read back as: core's canonical form of
/// the submitted arguments.
fn draft_of(args: &Value) -> FindCriteriaDraft {
    serde_json::from_value::<FindStartArgs>(args.clone())
        .expect("fixture args")
        .saved_criteria()
        .expect("fixture criteria are valid")
        .draft()
}

fn update_settings(record_recent_searches: Option<bool>) -> Command {
    Command::UpdateSettings {
        quick_search: None,
        theme: None,
        first_run_seen: None,
        pane_split_percent: None,
        column_widths: None,
        fn_bar_hidden: None,
        dock: Box::default(),
        preset: None,
        editor: None,
        editor_rules: None,
        open_created_file_in_editor: None,
        default_mode: None,
        wrap_f3: None,
        wrap_quick_view: None,
        maximized_f3: None,
        show_hidden: None,
        sort_key: None,
        sort_direction: None,
        confirm_permanent_delete: None,
        confirm_trash: None,
        offer_elevated_retry: None,
        density: None,
        icon_size: None,
        cursor_style: None,
        selection_style: None,
        selection_opacity: None,
        record_recent_searches,
        use_system_index: None,
        record_health: None,
        record_recent_folders: None,
        folder_suggestions: None,
        suggest_network_folders: None,
        suggest_removable_folders: None,
        suggestion_exclusions: None,
        project_places: None,
        history_keep_days: None,
        history_keep_jobs: None,
        pinned_commands: None,
        dry_run: None,
    }
}

struct Wire {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    _stores: TempDir,
    saved_path: PathBuf,
    recent_path: PathBuf,
    settings_path: PathBuf,
}

impl Wire {
    fn new() -> Self {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(fixture()));
        let mut ws = Workspace::new(table, vp("/here"), vp("/here")).expect("workspace");
        let stores = tempfile::tempdir().expect("stores");
        let saved_path = stores.path().join("saved-searches.json");
        let settings_path = stores.path().join("settings.toml");
        let store = SavedSearchStore::at(&saved_path);
        let recent_path = store.recent_path();
        ws.attach_saved_search_store(store);
        ws.set_settings_store(SettingsStore::at(&settings_path));
        for side in [PaneSide::Left, PaneSide::Right] {
            wait_listing(ws.column(side).active().file().expect("file tab").session());
        }
        Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
            _stores: stores,
            saved_path,
            recent_path,
            settings_path,
        }
    }

    fn command(&mut self, command: Command) -> Result<Option<QueryResult>, ApiError> {
        handle_command(&mut self.ws, &self.registry, command)
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<Option<QueryResult>, ApiError> {
        self.command(Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        })
    }

    fn query(&mut self, query: Query) -> Result<QueryResult, ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
    }

    fn set_recording(&mut self, enabled: bool) {
        self.command(update_settings(Some(enabled)))
            .expect("UpdateSettings record_recent_searches");
    }

    /// Submit `args` to `find.start` and wait for the walk to settle.
    fn search(&mut self, args: &Value) {
        if let Err(err) = self.exec("find.start", args.clone()) {
            panic!("find.start {args} failed: {err:?}");
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.ws.find_session().expect("find session").is_complete()
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert!(self.ws.find_session().expect("session").is_complete());
    }

    fn recents(&mut self) -> Result<RecentSearchList, ApiError> {
        match self.query(Query::RecentSearches)? {
            QueryResult::RecentSearches(list) => Ok(list),
            other => panic!("RecentSearches answered {other:?}"),
        }
    }

    fn entries(&mut self) -> Vec<FindCriteriaDraft> {
        self.recents().expect("recent searches").entries
    }

    fn load(&mut self, index: u32) -> Result<RecentSearchDraft, ApiError> {
        match self.query(Query::RecentSearch { index })? {
            QueryResult::RecentSearch(draft) => Ok(draft),
            other => panic!("RecentSearch answered {other:?}"),
        }
    }

    /// Everything the active search is: status (counts, submitted criteria)
    /// and hit rows.
    fn search_state(&mut self) -> (QueryResult, Vec<String>) {
        let status = self
            .query(Query::FindStatus { session: None })
            .expect("find status");
        let rows = match self
            .query(Query::Find {
                offset: 0,
                len: 100,
            })
            .expect("find window")
        {
            QueryResult::Find(result) => result.window.rows.into_iter().map(|r| r.name).collect(),
            other => panic!("Query::Find answered {other:?}"),
        };
        (status, rows)
    }

    /// The folders the active search was resolved to at submission.
    fn submitted_roots(&mut self) -> Vec<String> {
        match self
            .query(Query::FindStatus { session: None })
            .expect("find status")
        {
            QueryResult::FindStatus(status) => status
                .query
                .expect("submitted criteria")
                .roots
                .into_iter()
                .map(|root| root.path.text)
                .collect(),
            other => panic!("FindStatus answered {other:?}"),
        }
    }
}

fn kind(result: Result<impl std::fmt::Debug, ApiError>) -> ApiErrorKind {
    match result {
        Err(err) => err.kind,
        Ok(value) => panic!("expected a refusal, got {value:?}"),
    }
}

fn logs_in(root: &str) -> Value {
    json!({ "scope": "custom", "roots": [{ "path": root }], "name": "*.log" })
}

// ------------------------------------------------------------- opt-in ---

#[test]
fn recording_is_off_by_default_and_nothing_is_recorded() {
    let mut wire = Wire::new();
    let QueryResult::Settings(settings) = wire.query(Query::Settings).expect("settings") else {
        panic!("Settings answered something else");
    };
    assert!(
        !settings.find.record_recent_searches,
        "content text is private input: history recording defaults off"
    );

    wire.search(&logs_in("/elsewhere"));
    let list = wire.recents().expect("recent searches");
    assert!(!list.recording);
    assert!(list.entries.is_empty(), "nothing is recorded while off");
    assert!(
        !wire.recent_path.exists(),
        "an unrecorded search must not create the history file"
    );
}

#[test]
fn the_setting_round_trips_through_the_settings_file() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    let QueryResult::Settings(settings) = wire.query(Query::Settings).expect("settings") else {
        panic!("Settings answered something else");
    };
    assert!(settings.find.record_recent_searches);
    let body = fs::read_to_string(&wire.settings_path).expect("settings file");
    assert!(
        body.contains("[find]") && body.contains("record_recent_searches = true"),
        "the typed setting is persisted in settings.toml, got:\n{body}"
    );
    assert!(wire.recents().expect("recent searches").recording);
}

#[test]
fn only_successful_submissions_are_recorded_in_submitted_form() {
    let mut wire = Wire::new();
    wire.set_recording(true);

    // A validation failure and a refused start are not submissions.
    let invalid = json!({ "name": "(", "name_mode": "regex" });
    assert!(matches!(
        kind(wire.exec("find.start", invalid)),
        ApiErrorKind::InvalidFindCriteria { .. }
    ));
    let refused = json!({ "scope": "selected_folders", "name": "*.txt" });
    assert!(matches!(
        kind(wire.exec("find.start", refused)),
        ApiErrorKind::InvalidFindCriteria { .. }
    ));
    assert!(wire.entries().is_empty(), "refused starts are not recorded");

    let submitted = json!({
        "scope": "custom",
        "roots": [{ "path": "/elsewhere" }],
        "name": "*.log",
        "content": "hit",
        "content_whole_word": true,
        "modified": { "kind": "within", "amount": 3, "unit": "days" },
        "hidden": "exclude",
        "exclude_folders": ["tmp"]
    });
    wire.search(&submitted);
    assert_eq!(wire.entries(), [draft_of(&submitted)]);

    // The file holds the canonical draft — relative ages stay relative.
    let document: Value =
        serde_json::from_str(&fs::read_to_string(&wire.recent_path).expect("history file"))
            .expect("history JSON");
    assert_eq!(document["version"], json!(RECENT_SEARCHES_SCHEMA_VERSION));
    assert_eq!(
        document["recent"][0],
        serde_json::to_value(draft_of(&submitted)).expect("draft json")
    );
    assert_eq!(
        document["recent"][0]["modified"],
        json!({ "kind": "within", "amount": 3, "unit": "days" })
    );
    assert!(
        !wire.saved_path.exists(),
        "recording never writes the explicit saved searches"
    );
}

// ------------------------------------------------- order, dedupe and cap ---

#[test]
fn a_resubmission_moves_to_the_front_without_a_duplicate() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    let first = logs_in("/elsewhere");
    let second = json!({ "scope": "custom", "roots": [{ "path": "/here" }], "name": "*.txt" });
    wire.search(&first);
    wire.search(&second);
    assert_eq!(wire.entries(), [draft_of(&second), draft_of(&first)]);

    wire.search(&first);
    assert_eq!(
        wire.entries(),
        [draft_of(&first), draft_of(&second)],
        "the resubmitted criteria move to the front, once"
    );
}

#[test]
fn the_eleventh_submission_evicts_the_oldest() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    let submissions: Vec<Value> = (0..=RECENT_SEARCHES_MAX)
        .map(|n| {
            json!({ "scope": "custom", "roots": [{ "path": "/elsewhere" }], "name": format!("*.n{n}") })
        })
        .collect();
    for args in &submissions {
        wire.search(args);
    }
    let expected: Vec<FindCriteriaDraft> = submissions
        .iter()
        .rev()
        .take(RECENT_SEARCHES_MAX)
        .map(draft_of)
        .collect();
    let entries = wire.entries();
    assert_eq!(entries.len(), RECENT_SEARCHES_MAX);
    assert_eq!(entries, expected, "newest first, the oldest dropped");
    assert!(
        !entries.contains(&draft_of(&submissions[0])),
        "the first submission is the one evicted"
    );
}

// ----------------------------------------------------- clear and disable ---

#[test]
fn clearing_empties_the_history_keeps_recording_and_leaves_the_search() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    wire.search(&logs_in("/elsewhere"));
    wire.search(&logs_in("/elsewhere/deep"));
    let before = wire.search_state();

    wire.exec("find.recent.clear", Value::Null)
        .expect("find.recent.clear");
    let list = wire.recents().expect("recent searches");
    assert!(list.entries.is_empty());
    assert!(list.recording, "clearing does not disable recording");
    assert_eq!(wire.search_state(), before, "clearing touched the search");
    let document: Value =
        serde_json::from_str(&fs::read_to_string(&wire.recent_path).expect("history file"))
            .expect("history JSON");
    assert_eq!(
        document["recent"],
        json!([]),
        "the cleared history is written"
    );

    let next = logs_in("/here");
    wire.search(&next);
    assert_eq!(wire.entries(), [draft_of(&next)]);
}

#[test]
fn disabling_clears_the_history_and_stops_recording() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    wire.search(&logs_in("/elsewhere"));
    wire.search(&logs_in("/here"));
    assert_eq!(wire.entries().len(), 2);

    wire.set_recording(false);
    let list = wire.recents().expect("recent searches");
    assert!(!list.recording);
    assert!(list.entries.is_empty(), "disabling clears the history");
    let raw = fs::read_to_string(&wire.recent_path).expect("history file");
    assert!(
        !raw.contains("*.log"),
        "no recorded criteria remain on disk after disabling:\n{raw}"
    );

    wire.search(&logs_in("/elsewhere/deep"));
    assert!(
        wire.entries().is_empty(),
        "nothing is recorded once disabled"
    );
}

// ------------------------------------------------------- load semantics ---

#[test]
fn a_pane_scope_is_recorded_as_the_scope_and_re_resolves_on_the_next_submission() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    let pane_search = json!({ "scope": "current_pane", "name": "*" });
    wire.search(&pane_search);
    assert_eq!(wire.submitted_roots(), ["/here"]);
    let custom = logs_in("/elsewhere");
    wire.search(&custom);

    // The panes move on; the recorded draft keeps the scope, not /here.
    wire.ws
        .navigate(PaneSide::Left, vp("/elsewhere/deep"))
        .expect("navigate");
    wait_listing(
        wire.ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .session(),
    );
    let loaded = wire.load(1).expect("load the pane-scoped entry");
    assert_eq!(loaded.criteria, draft_of(&pane_search));
    assert_eq!(loaded.criteria.scope, FindScope::CurrentPane);
    assert!(loaded.criteria.roots.is_empty(), "no stale folder is kept");
    assert!(loaded.roots.is_empty());

    wire.search(&serde_json::to_value(&loaded.criteria).expect("draft json"));
    assert_eq!(
        wire.submitted_roots(),
        ["/elsewhere/deep"],
        "the scope resolves against the panes as they are at submission"
    );

    // Custom roots stay explicit wherever the panes are.
    let explicit = wire.load(1).expect("load the custom entry");
    assert_eq!(explicit.criteria, draft_of(&custom));
    assert_eq!(explicit.roots, [SavedSearchRootState::Available]);
}

#[test]
fn loading_never_touches_the_active_search_and_unknown_indexes_are_typed() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    let recorded = logs_in("/here");
    wire.search(&recorded);
    wire.search(&logs_in("/elsewhere"));
    let before = wire.search_state();

    let loaded = wire.load(1).expect("load");
    assert_eq!(loaded.index, 1);
    assert_eq!(loaded.criteria, draft_of(&recorded));
    assert_eq!(wire.search_state(), before, "loading touched the search");
    assert_eq!(
        wire.entries().len(),
        2,
        "loading does not record or reorder"
    );

    assert_eq!(kind(wire.load(2)), ApiErrorKind::UnknownRecentSearch);
    assert_eq!(wire.search_state(), before);
}

#[test]
fn promoting_a_recent_entry_follows_the_saved_search_name_rules() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    let kept = logs_in("/here");
    wire.exec(
        "find.saved.save",
        json!({ "name": "Mine", "criteria": kept.clone() }),
    )
    .expect("seed saved search");
    let recent = logs_in("/elsewhere");
    wire.search(&recent);
    let draft = serde_json::to_value(&wire.load(0).expect("load").criteria).expect("draft json");

    assert_eq!(
        kind(wire.exec(
            "find.saved.save",
            json!({ "name": " mine ", "criteria": draft.clone() })
        )),
        ApiErrorKind::SavedSearchNameTaken
    );
    let QueryResult::SavedSearch(unchanged) = wire
        .query(Query::SavedSearch {
            name: "Mine".to_owned(),
        })
        .expect("saved search")
    else {
        panic!("SavedSearch answered something else");
    };
    assert_eq!(unchanged.criteria, draft_of(&kept));

    wire.exec(
        "find.saved.save",
        json!({ "name": "MINE", "criteria": draft, "overwrite": true }),
    )
    .expect("overwrite");
    let QueryResult::SavedSearch(replaced) = wire
        .query(Query::SavedSearch {
            name: "mine".to_owned(),
        })
        .expect("saved search")
    else {
        panic!("SavedSearch answered something else");
    };
    assert_eq!(replaced.criteria, draft_of(&recent));
}

// -------------------------------------------------------------- failures ---

#[test]
fn a_newer_history_file_is_reported_and_preserved_and_searching_still_works() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    let future = r#"{"version": 9, "recent": []}"#;
    fs::write(&wire.recent_path, future).expect("future file");
    let expected = ApiErrorKind::SavedSearchUnsupportedVersion {
        found: 9,
        supported: RECENT_SEARCHES_SCHEMA_VERSION,
    };

    assert_eq!(kind(wire.recents()), expected);
    wire.search(&logs_in("/elsewhere"));
    assert_eq!(
        wire.search_state().1.len(),
        2,
        "a history that cannot be written never refuses the search"
    );
    assert_eq!(kind(wire.exec("find.recent.clear", Value::Null)), expected);
    assert_eq!(kind(wire.load(0)), expected);
    assert_eq!(
        fs::read_to_string(&wire.recent_path).expect("file"),
        future,
        "a newer history file is never overwritten"
    );
}

#[test]
fn a_failed_history_write_is_reported_and_keeps_the_previous_history() {
    let mut wire = Wire::new();
    wire.set_recording(true);
    let first = logs_in("/elsewhere");
    wire.search(&first);
    let before = fs::read(&wire.recent_path).expect("history file");

    let mut temp = wire.recent_path.clone().into_os_string();
    temp.push(".lock");
    fs::create_dir(PathBuf::from(temp)).expect("block the temporary sibling");
    wire.search(&logs_in("/here"));
    assert_eq!(wire.search_state().1.len(), 0, "the search itself ran");

    let list = wire.recents().expect("recent searches");
    assert_eq!(
        list.entries,
        [draft_of(&first)],
        "the prior history is kept"
    );
    assert!(
        list.record_error.is_some(),
        "the failed recording is reported, not hidden"
    );
    assert_eq!(fs::read(&wire.recent_path).expect("file"), before);
}

#[test]
fn recent_search_commands_are_catalogued() {
    let mut wire = Wire::new();
    let QueryResult::Commands(commands) = wire
        .query(Query::Commands { query: None })
        .expect("commands")
    else {
        panic!("Commands answered something else");
    };
    assert!(
        commands
            .iter()
            .any(|command| command.id == "find.recent.clear"),
        "`find.recent.clear` must be catalogued"
    );
}

// ---------------------------------------------------------- remote roots ---

/// A search over a folder of a saved SFTP connection records the
/// connection's identity (never its password); once that connection is
/// gone the recent entry loads with the root unavailable and its identity
/// kept verbatim, and resubmitting it is refused rather than searched as
/// some other place.
#[test]
fn a_remote_root_is_recorded_by_connection_identity_without_credentials() {
    use quickthorn_core::{AutoReconnectOptions, ConnectionKind, ConnectionStore, SavedConnection};
    use quickthorn_platform::credentials::SFTP_SERVICE;
    use quickthorn_platform::credentials::{sftp_account, CredentialStore, FakeCredentialStore};
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    use quickthorn_vfs::{LocalProvider, VfsProvider};

    let server = FixtureServer::start(&[(
        "team",
        FixtureNode::Dir(&[("report.log", FixtureNode::File(b"remote"))]),
    )]);
    let local = tempfile::tempdir().expect("local root");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(LocalProvider::new(local.path().to_path_buf()))
            as Arc<dyn VfsProvider + Send + Sync>,
    );
    let ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    let stores = tempfile::tempdir().expect("stores");
    let store = SavedSearchStore::at(stores.path().join("saved-searches.json"));
    let recent_path = store.recent_path();
    let mut wire = Wire {
        ws,
        registry: build_registry().expect("registry"),
        keymap: default_keymap().expect("keymap"),
        saved_path: store.path().to_path_buf(),
        recent_path: recent_path.clone(),
        settings_path: stores.path().join("settings.toml"),
        _stores: stores,
    };
    wire.ws.attach_saved_search_store(store);
    wire.ws
        .set_settings_store(SettingsStore::at(&wire.settings_path));

    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let connections = tempfile::tempdir().expect("connections");
    let connection_store = ConnectionStore::at(connections.path().join("connections.toml"));
    connection_store
        .save(SavedConnection {
            id: String::new(),
            nickname: "Team Vault".to_owned(),
            kind: ConnectionKind::Sftp,
            host: host.clone(),
            port,
            username: FIXTURE_USER.to_owned(),
            remote_root: Some("/".to_owned()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("save connection");
    wire.ws.set_connection_store(connection_store);
    let credentials = Arc::new(FakeCredentialStore::new());
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account(FIXTURE_USER, &host, port),
            FIXTURE_PASS,
        )
        .expect("seed credential");
    wire.ws.set_credential_store(credentials);
    let location = wire
        .ws
        .connect_saved(
            "Team Vault",
            &AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            },
        )
        .expect("connect saved connection");
    let root = wire
        .ws
        .list_locations(false)
        .into_iter()
        .find(|candidate| candidate.id == location)
        .expect("registered location")
        .root;
    let team = format!(
        "{}/team",
        VPath::from_os_path(&root).expect("remote root").display()
    );

    wire.set_recording(true);
    let submitted = json!({ "scope": "custom", "roots": [{ "path": team }], "name": "*.log" });
    wire.search(&submitted);
    assert_eq!(
        wire.search_state().1.len(),
        1,
        "the remote folder was searched"
    );

    let recorded = wire.load(0).expect("load");
    let identity = recorded.criteria.roots[0]
        .remote
        .clone()
        .expect("the recorded root carries the connection identity");
    assert_eq!(
        serde_json::to_value(&identity).expect("identity json"),
        json!({
            "protocol": "sftp",
            "host": host,
            "port": port,
            "username": FIXTURE_USER,
            "root": "/",
            "relative_path": "team"
        })
    );
    assert_eq!(recorded.roots, [SavedSearchRootState::Available]);
    let raw = fs::read_to_string(&recent_path).expect("history file");
    assert!(
        !raw.contains(FIXTURE_PASS) && !raw.to_lowercase().contains("password"),
        "no credential is ever written to the history:\n{raw}"
    );
    let listed = serde_json::to_string(&wire.recents().expect("list")).expect("list json");
    assert!(!listed.contains(FIXTURE_PASS), "nor returned: {listed}");

    wire.ws
        .disconnect_location(&location)
        .expect("disconnect the connection");
    let unavailable = wire.load(0).expect("load after disconnect");
    assert_eq!(unavailable.roots, [SavedSearchRootState::Unavailable]);
    assert_eq!(
        unavailable.criteria.roots[0].remote.as_ref(),
        Some(&identity),
        "the identity is kept, never replaced by another location"
    );
    let resubmitted = serde_json::to_value(&unavailable.criteria).expect("draft json");
    assert!(matches!(
        kind(wire.exec("find.start", resubmitted)),
        ApiErrorKind::InvalidFindCriteria { field, .. } if field == "roots[0].remote"
    ));
    drop(server);
}
