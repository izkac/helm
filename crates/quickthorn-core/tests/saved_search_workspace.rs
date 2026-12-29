//! workspace-find-redesign 7.1: saved searches through the real wire path —
//! `find.saved.save` / `find.saved.rename` / `find.saved.delete`
//! (`Command::Execute` → registry) and `Query::SavedSearches` /
//! `Query::SavedSearch` — against a workspace with a live find session.
//!
//! The find-files spec scenarios pinned here: "Saved search round-trip
//! leaves results intact" (saving, loading, renaming and deleting never
//! start, stop or replace the active search or its results) and "Save
//! failure retains useful state" (a failed write or a future schema keeps
//! the prior file and the active search, with a typed error).
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, FindCriteriaProblem, FindScope, PaneSide, Query, QueryResult,
    SavedSearchDraft, SavedSearchInfo, SavedSearchNameProblem, SavedSearchRootState,
    SAVED_SEARCH_NAME_MAX_BYTES,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, FindStartArgs, Keymap,
    ListingSession, Registry, SavedSearchStore, Workspace, SAVED_SEARCHES_SCHEMA_VERSION,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use tempfile::TempDir;

// ------------------------------------------------------------- fixtures ---

const FIND_ROOT: &str = "/elsewhere";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn fixture() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/here")
        .file_with_content("/here/a.txt", b"alpha".to_vec())
        .dir(FIND_ROOT)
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

/// Criteria a user saves while a different search is showing.
fn saved_args() -> Value {
    json!({
        "scope": "custom",
        "roots": [{ "path": "/here" }, { "path": "/elsewhere/deep" }],
        "name": "*.txt; *.md",
        "name_mode": "wildcard",
        "content": "alpha",
        "content_whole_word": true,
        "target": "files",
        "extension_groups": ["documents"],
        "modified": { "kind": "older_than", "amount": 2, "unit": "weeks" },
        "hidden": "exclude",
        "max_depth": 2,
        "exclude_files": ["*.bak"],
        "exclude_folders": ["target"]
    })
}

fn expected_draft(args: Value) -> quickthorn_api::FindCriteriaDraft {
    serde_json::from_value::<FindStartArgs>(args)
        .expect("fixture args")
        .saved_criteria()
        .expect("fixture criteria are valid")
        .draft()
}

struct Wire {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    _store_dir: TempDir,
    store_path: PathBuf,
}

impl Wire {
    fn new() -> Self {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(fixture()));
        let mut ws = Workspace::new(table, vp("/"), vp("/")).expect("workspace");
        let store_dir = tempfile::tempdir().expect("store dir");
        let store_path = store_dir.path().join("saved-searches.json");
        ws.attach_saved_search_store(SavedSearchStore::at(&store_path));
        for side in [PaneSide::Left, PaneSide::Right] {
            wait_listing(ws.column(side).active().file().expect("file tab").session());
        }
        Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
            _store_dir: store_dir,
            store_path,
        }
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
    }

    fn run(&mut self, id: &str, args: Value) {
        if let Err(err) = self.exec(id, args.clone()) {
            panic!("{id} {args} failed: {err:?}");
        }
    }

    fn query(&mut self, query: Query) -> Result<QueryResult, ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
    }

    fn start_find(&mut self) {
        self.run("find.start", json!({ "name": "*.log", "root": FIND_ROOT }));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.ws.find_session().expect("find session").is_complete()
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert!(self.ws.find_session().expect("session").is_complete());
    }

    /// Everything the active search is: status, counts, submitted criteria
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

    fn list(&mut self) -> Result<Vec<SavedSearchInfo>, ApiError> {
        match self.query(Query::SavedSearches)? {
            QueryResult::SavedSearches(entries) => Ok(entries),
            other => panic!("SavedSearches answered {other:?}"),
        }
    }

    fn load(&mut self, name: &str) -> Result<SavedSearchDraft, ApiError> {
        match self.query(Query::SavedSearch {
            name: name.to_owned(),
        })? {
            QueryResult::SavedSearch(draft) => Ok(draft),
            other => panic!("SavedSearch answered {other:?}"),
        }
    }

    fn save(&mut self, name: &str, criteria: Value) -> Result<Option<QueryResult>, ApiError> {
        self.exec(
            "find.saved.save",
            json!({ "name": name, "criteria": criteria }),
        )
    }
}

fn kind(result: Result<impl std::fmt::Debug, ApiError>) -> ApiErrorKind {
    match result {
        Err(err) => err.kind,
        Ok(value) => panic!("expected a refusal, got {value:?}"),
    }
}

// ----------------------------------------------------------- round trip ---

#[test]
fn save_load_rename_and_delete_leave_the_active_search_and_results_alone() {
    let mut wire = Wire::new();
    wire.start_find();
    let before = wire.search_state();
    assert_eq!(before.1.len(), 2, "the active search found both logs");

    wire.save("Docs here", saved_args()).expect("save");
    assert_eq!(wire.search_state(), before, "saving touched the search");

    assert_eq!(
        wire.list().expect("list"),
        [SavedSearchInfo {
            name: "Docs here".to_owned(),
            scope: FindScope::Custom,
            // The list carries what the Saved page summarizes, so it needs no
            // per-entry query (and no per-entry read of the file).
            criteria: Some(expected_draft(saved_args())),
        }]
    );
    let loaded = wire.load("docs HERE").expect("load");
    assert_eq!(loaded.name, "Docs here");
    assert_eq!(loaded.criteria, expected_draft(saved_args()));
    assert_eq!(
        loaded.roots,
        [
            SavedSearchRootState::Available,
            SavedSearchRootState::Available
        ]
    );
    assert_eq!(wire.search_state(), before, "loading touched the search");

    wire.run(
        "find.saved.rename",
        json!({ "name": "Docs here", "new_name": "Local docs" }),
    );
    assert_eq!(wire.search_state(), before, "renaming touched the search");
    assert_eq!(
        wire.load("Local docs").expect("renamed").criteria,
        loaded.criteria
    );

    wire.run("find.saved.delete", json!({ "name": "local docs" }));
    assert_eq!(wire.search_state(), before, "deleting touched the search");
    assert!(wire.list().expect("list").is_empty());

    // The loaded draft starts a search only when explicitly submitted.
    let submitted = serde_json::to_value(&loaded.criteria).expect("draft json");
    wire.run("find.start", submitted);
    let after = wire.search_state();
    assert_ne!(after, before, "an explicit start replaces the search");
}

#[test]
fn loading_with_no_search_starts_none() {
    let mut wire = Wire::new();
    wire.save("Docs here", saved_args()).expect("save");
    wire.load("Docs here").expect("load");
    assert!(wire.ws.find_session().is_none());
    assert!(matches!(
        kind(wire.query(Query::FindStatus { session: None })),
        ApiErrorKind::NoFindSession
    ));
}

#[test]
fn overwrite_is_explicit_on_the_wire() {
    let mut wire = Wire::new();
    wire.save("Mine", saved_args()).expect("save");
    let other = json!({ "name": "*.rs" });
    assert_eq!(
        kind(wire.save("MINE", other.clone())),
        ApiErrorKind::SavedSearchNameTaken
    );
    assert_eq!(
        wire.load("mine").expect("unchanged").criteria,
        expected_draft(saved_args())
    );
    wire.run(
        "find.saved.save",
        json!({ "name": "MINE", "criteria": other.clone(), "overwrite": true }),
    );
    let replaced = wire.load("mine").expect("replaced");
    assert_eq!(replaced.name, "MINE");
    assert_eq!(replaced.criteria, expected_draft(other));
}

// ------------------------------------------------------------- refusals ---

#[test]
fn invalid_criteria_are_refused_field_by_field_before_anything_is_written() {
    let mut wire = Wire::new();
    let bad_root = kind(wire.save("Bad", json!({ "roots": [{ "path": "relative" }] })));
    assert!(
        matches!(&bad_root, ApiErrorKind::InvalidFindCriteria { field, .. } if field == "roots[0].path"),
        "got {bad_root:?}"
    );
    let bad_regex = kind(wire.save("Bad", json!({ "name": "(", "name_mode": "regex" })));
    assert!(
        matches!(
            &bad_regex,
            ApiErrorKind::InvalidFindCriteria { field, problem: FindCriteriaProblem::InvalidRegex }
                if field == "name"
        ),
        "got {bad_regex:?}"
    );
    let long_text = "x".repeat(quickthorn_api::FIND_QUERY_TEXT_MAX_BYTES + 1);
    let too_long = kind(wire.save("Bad", json!({ "content": long_text })));
    assert!(
        matches!(
            &too_long,
            ApiErrorKind::InvalidFindCriteria { field, problem: FindCriteriaProblem::TooLong { .. } }
                if field == "content"
        ),
        "got {too_long:?}"
    );
    assert!(
        !wire.store_path.exists(),
        "a refused save must not create or write the store"
    );
}

#[test]
fn store_refusals_cross_the_wire_typed() {
    let mut wire = Wire::new();
    let long_name = "n".repeat(SAVED_SEARCH_NAME_MAX_BYTES + 1);
    assert_eq!(
        kind(wire.save(&long_name, saved_args())),
        ApiErrorKind::SavedSearchNameInvalid {
            problem: SavedSearchNameProblem::TooLong {
                max_bytes: SAVED_SEARCH_NAME_MAX_BYTES as u32,
            },
        }
    );
    assert_eq!(kind(wire.load("nothing")), ApiErrorKind::UnknownSavedSearch);
    assert_eq!(
        kind(wire.exec("find.saved.delete", json!({ "name": "nothing" }))),
        ApiErrorKind::UnknownSavedSearch
    );

    fs::write(&wire.store_path, "{ not json").expect("malformed");
    assert_eq!(kind(wire.list()), ApiErrorKind::SavedSearchSyntax);

    // Without a store attached there is nowhere to save: refused, typed.
    let mut unattached = Wire::new();
    unattached.ws = {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(fixture()));
        Workspace::new(table, vp("/"), vp("/")).expect("workspace")
    };
    assert_eq!(
        kind(unattached.save("Docs", saved_args())),
        ApiErrorKind::SavedSearchIo
    );
    assert_eq!(kind(unattached.list()), ApiErrorKind::SavedSearchIo);
}

#[test]
fn a_failed_write_or_future_schema_keeps_prior_data_and_the_search() {
    let mut wire = Wire::new();
    wire.start_find();
    let before_search = wire.search_state();
    wire.save("Kept", saved_args()).expect("seed");
    let before_file = fs::read(&wire.store_path).expect("seeded file");

    fs::create_dir(wire.store_path.with_file_name("saved-searches.json.lock"))
        .expect("block the write lock");
    assert_eq!(
        kind(wire.save("Lost", json!({ "name": "*.rs" }))),
        ApiErrorKind::SavedSearchIo
    );
    assert_eq!(fs::read(&wire.store_path).expect("file"), before_file);
    assert_eq!(
        wire.list().expect("prior data still lists"),
        [SavedSearchInfo {
            name: "Kept".to_owned(),
            scope: FindScope::Custom,
            criteria: Some(expected_draft(saved_args())),
        }]
    );
    assert_eq!(wire.search_state(), before_search);

    // The cause is fixed; now the file itself is what is wrong.
    fs::remove_dir(wire.store_path.with_file_name("saved-searches.json.lock")).expect("unblock");
    let future = r#"{"version": 9, "searches": []}"#;
    fs::write(&wire.store_path, future).expect("future file");
    let expected = ApiErrorKind::SavedSearchUnsupportedVersion {
        found: 9,
        supported: SAVED_SEARCHES_SCHEMA_VERSION,
    };
    assert_eq!(kind(wire.list()), expected);
    assert_eq!(kind(wire.save("New", json!({ "name": "*.rs" }))), expected);
    assert_eq!(
        kind(wire.exec(
            "find.saved.rename",
            json!({ "name": "Kept", "new_name": "Other" })
        )),
        expected
    );
    assert_eq!(fs::read_to_string(&wire.store_path).expect("file"), future);
    assert_eq!(wire.search_state(), before_search);
}

// ---------------------------------------------------------- remote roots ---

#[test]
fn a_remote_root_that_is_not_connected_loads_unavailable_with_its_identity_kept() {
    let mut wire = Wire::new();
    let remote = json!({
        "protocol": "sftp",
        "host": "files.example",
        "port": 22,
        "username": "me",
        "root": "/srv",
        "relative_path": "reports"
    });
    let criteria = json!({
        "roots": [{ "path": "/here" }, { "path": "/elsewhere", "remote": remote }],
        "name": "*.pdf"
    });
    wire.save("Mixed", criteria.clone()).expect("save");
    let loaded = wire.load("Mixed").expect("load");
    assert_eq!(
        loaded.roots,
        [
            SavedSearchRootState::Available,
            SavedSearchRootState::Unavailable
        ]
    );
    assert_eq!(
        serde_json::to_value(&loaded.criteria.roots[1].remote).expect("identity json"),
        remote,
        "the saved identity comes back verbatim, never replaced"
    );
    let raw = fs::read_to_string(&wire.store_path).expect("file");
    assert!(
        !raw.contains("password"),
        "no credential field is ever persisted"
    );
}

#[test]
fn saved_search_commands_are_catalogued() {
    let mut wire = Wire::new();
    let QueryResult::Commands(commands) = wire
        .query(Query::Commands { query: None })
        .expect("commands")
    else {
        panic!("Commands answered something else");
    };
    for id in ["find.saved.save", "find.saved.rename", "find.saved.delete"] {
        assert!(
            commands.iter().any(|command| command.id == id),
            "`{id}` must be catalogued"
        );
    }
}

/// The counterpart of the test above: a root of a **connected** saved
/// connection, saved with the identity it was captured with, loads
/// `Available` — so an implementation that reports every remote root as
/// unavailable fails here — and turns `Unavailable` only once the
/// connection is gone. A root whose saved identity names some other place
/// (same path, other host) is unavailable even while the connection is up.
#[test]
fn a_connected_remote_root_loads_available_until_its_connection_goes() {
    use quickthorn_core::{AutoReconnectOptions, ConnectionKind, ConnectionStore, SavedConnection};
    use quickthorn_platform::credentials::{
        sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
    };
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
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store_path = store_dir.path().join("saved-searches.json");
    ws.attach_saved_search_store(SavedSearchStore::at(&store_path));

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
    ws.set_connection_store(connection_store);
    let credentials = Arc::new(FakeCredentialStore::new());
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account(FIXTURE_USER, &host, port),
            FIXTURE_PASS,
        )
        .expect("seed credential");
    ws.set_credential_store(credentials);
    let location = ws
        .connect_saved(
            "Team Vault",
            &AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            },
        )
        .expect("connect saved connection");
    let root = ws
        .list_locations(false)
        .into_iter()
        .find(|candidate| candidate.id == location)
        .expect("registered location")
        .root;
    let team = format!(
        "{}/team",
        VPath::from_os_path(&root).expect("remote root").display()
    );

    let identity = |host: &str| {
        json!({
            "protocol": "sftp",
            "host": host,
            "port": port,
            "username": FIXTURE_USER,
            "root": "/",
            "relative_path": "team"
        })
    };
    let mut wire = Wire {
        ws,
        registry: build_registry().expect("registry"),
        keymap: default_keymap().expect("keymap"),
        _store_dir: store_dir,
        store_path,
    };
    wire.save(
        "Vault",
        json!({
            "scope": "custom",
            "roots": [
                { "path": team, "remote": identity(&host) },
                { "path": team, "remote": identity("someone-else.example") }
            ],
            "name": "*.log"
        }),
    )
    .expect("save");

    assert_eq!(
        wire.load("Vault").expect("load while connected").roots,
        [
            SavedSearchRootState::Available,
            SavedSearchRootState::Unavailable
        ],
        "the connected root is available; a root naming another host is not"
    );

    wire.ws
        .disconnect_location(&location)
        .expect("disconnect the connection");
    assert_eq!(
        wire.load("Vault").expect("load after disconnect").roots,
        [
            SavedSearchRootState::Unavailable,
            SavedSearchRootState::Unavailable
        ]
    );
    drop(server);
}
