//! Store-path isolation for this crate's tests (F40).
//!
//! # The race this exists to end
//!
//! `ShellState::open` reads ambient queue, settings, connections, and hotlist
//! paths from the environment, falling back to the platform data directory
//! for each one that is unset. The tests in a binary run in
//! parallel threads and `std::env` is process-global, so an open is reading
//! whatever the environment says at that instant, whoever set it.
//!
//! There were two locks: `settings_file::ENV_LOCK` and a second one declared
//! inside `app`'s test module. Two tests holding *different* locks are not
//! serialised at all. Worse, the most common helper of all — `open_app` —
//! held neither, so it raced everything: one test points `QUICKTHORN_QUEUE_DIR` at a
//! fixture whose `queue.jsonl` is a *directory* (deliberately, to prove the
//! failure path), and any `open_app` running concurrently picked that up and
//! came back with no engine attached. Measured before this change: one failing
//! run in twelve, on tests that never touch the environment themselves.
//!
//! # The shape
//!
//! One process-wide lock — [`quickthorn_testkit::env::env_lock`], the same one
//! `quickthorn-desktop` uses — held only across the open, plus per-call paths so no
//! two shells in a binary can ever be looking at the same queue. The lock is
//! reentrant per thread so a test that brackets its own environment change can
//! still call these helpers inside that bracket.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use quickthorn_core::managed::ManagedStore;
use quickthorn_core::Clock;
use quickthorn_platform::drives::{DriveCache, DriveProbe, DriveSnapshot, VolumeKind};
use quickthorn_testkit::env::{env_lock, scoped_var};
use tempfile::TempDir;

use crate::app::App;
use crate::connections_file::CONNECTIONS_FILE_ENV;
use crate::hotlist_file::HOTLIST_FILE_ENV;
use crate::queue_dir::QUEUE_DIR_ENV;
use crate::saved_searches_file::SAVED_SEARCHES_FILE_ENV;
use crate::settings_file::SETTINGS_FILE_ENV;
use crate::ShellState;

/// An [`App`] whose shell's ambient stores live in a tempdir it owns.
///
/// Derefs both ways, so it stands in for an `App` at every call site that had
/// one before — which is the point: converting the suite must not touch a
/// single assertion.
///
/// Field order is load-bearing. Rust drops struct fields in declaration order,
/// so the app (and the queue engine inside it) is gone before the directory
/// its journal lives in is removed.
pub(crate) struct IsolatedApp {
    app: App,
    _stores: TempDir,
}

impl IsolatedApp {
    fn stores_path(&self) -> &Path {
        self._stores.path()
    }

    fn connections_path(&self) -> PathBuf {
        self.shell()
            .with_workspace(|ws, _, _| {
                ws.connection_store()
                    .map(|store| store.path().to_path_buf())
            })
            .expect("isolated shell has a connection store")
    }

    fn hotlist_path(&self) -> PathBuf {
        self.shell()
            .with_workspace(|ws, _, _| ws.hotlist_store().map(|store| store.path().to_path_buf()))
            .expect("isolated shell has a hotlist store")
    }

    fn known_hosts_path(&self) -> &Path {
        self.shell()
            .known_hosts_path()
            .expect("isolated shell retains known_hosts")
    }

    fn shell(&self) -> &ShellState {
        self.app.shell()
    }
}

impl Deref for IsolatedApp {
    type Target = App;

    fn deref(&self) -> &App {
        &self.app
    }
}

impl DerefMut for IsolatedApp {
    fn deref_mut(&mut self) -> &mut App {
        &mut self.app
    }
}

/// Open an app on `root` with private ambient store paths.
pub(crate) fn open_isolated_app(root: &Path) -> IsolatedApp {
    open_inner(root, StartupFixture::default())
}

pub(crate) fn open_isolated_app_with_clock(root: &Path, clock: Arc<dyn Clock>) -> IsolatedApp {
    open_inner(
        root,
        StartupFixture {
            clock: Some(clock),
            ..Default::default()
        },
    )
}

/// Startup fixtures that need to seed, lock, and reopen one suggestions file.
/// The caller owns `stores` until the returned app has been dropped.
pub(crate) fn open_isolated_app_with_suggestions_at(
    root: &Path,
    stores: &Path,
    suggestions: &Path,
) -> App {
    let _guard = env_lock();
    let paths = [
        (QUEUE_DIR_ENV, stores.join("queue")),
        (SETTINGS_FILE_ENV, stores.join("settings.toml")),
        ("QUICKTHORN_KEYMAP_FILE", stores.join("keymap.toml")),
        (CONNECTIONS_FILE_ENV, stores.join("connections.toml")),
        (HOTLIST_FILE_ENV, stores.join("hotlist.toml")),
        (SAVED_SEARCHES_FILE_ENV, stores.join("saved-searches.json")),
        (
            "QUICKTHORN_FOLDER_SUGGESTIONS_FILE",
            suggestions.to_path_buf(),
        ),
        ("QUICKTHORN_SFTP_KNOWN_HOSTS", stores.join("known_hosts")),
    ];
    let _vars: Vec<_> = paths
        .iter()
        .map(|(key, path)| scoped_var(key, Some(path.as_os_str())))
        .collect();
    let _trace = scoped_var("QUICKTHORN_SUGGESTIONS_TRACE", None);
    let _credentials = scoped_var(
        "QUICKTHORN_FAKE_CREDENTIALS",
        Some(std::ffi::OsStr::new("1")),
    );
    let shell = ShellState::open(root).expect("suggestions never block startup");
    shell
        .with_workspace_mut(|ws, _| ws.set_managed_store(ManagedStore::at(stores.join("managed"))));
    App::new(shell)
}

/// Open an app on `root` against a caller-supplied queue directory.
///
/// For the tests that seed a journal, break one on purpose, or read jobs back
/// out of it. The settings file is still private.
pub(crate) fn open_isolated_app_with_queue(root: &Path, queue: &Path) -> IsolatedApp {
    open_inner(
        root,
        StartupFixture {
            queue: Some(queue),
            ..Default::default()
        },
    )
}

/// Open an app with exact settings text at its private settings path.
pub(crate) fn open_isolated_app_with_settings(root: &Path, settings_source: &str) -> IsolatedApp {
    open_inner(
        root,
        StartupFixture {
            settings: Some(settings_source),
            ..Default::default()
        },
    )
}

/// Open an app with exact user keymap text at its private keymap path.
pub(crate) fn open_isolated_app_with_keymap(root: &Path, source: &str) -> IsolatedApp {
    open_inner(
        root,
        StartupFixture {
            keymap: Some(KeymapFixture::File(source)),
            ..Default::default()
        },
    )
}

pub(crate) fn open_isolated_app_with_unreadable_keymap(root: &Path) -> IsolatedApp {
    open_inner(
        root,
        StartupFixture {
            keymap: Some(KeymapFixture::Directory),
            ..Default::default()
        },
    )
}

enum KeymapFixture<'a> {
    File(&'a str),
    Directory,
}

pub(crate) fn open_isolated_app_with_connections(
    root: &Path,
    connections_source: Option<&str>,
) -> IsolatedApp {
    open_inner(
        root,
        StartupFixture {
            connections: connections_source,
            ..Default::default()
        },
    )
}

/// Open an app with exact favorites (hotlist) store text at its private path.
pub(crate) fn open_isolated_app_with_hotlist(root: &Path, source: &str) -> IsolatedApp {
    open_inner(
        root,
        StartupFixture {
            hotlist: Some(source),
            ..Default::default()
        },
    )
}

pub(crate) fn open_isolated_app_with_connections_error(root: &Path, reason: &str) -> IsolatedApp {
    open_inner(
        root,
        StartupFixture {
            connections_error: Some(reason),
            ..Default::default()
        },
    )
}

/// This computer's own drives, without the network shares mounted on it.
/// A share that shows up part-way through a test adds rows to location lists
/// and outdates the favorites picker's results.
struct WithoutNetworkShares(DriveCache);

impl DriveProbe for WithoutNetworkShares {
    fn probe(&self) -> DriveSnapshot {
        let mut snapshot = self.0.refresh();
        snapshot
            .entries
            .retain(|entry| entry.kind != VolumeKind::Network && entry.smb_identity.is_none());
        snapshot
    }
}

#[derive(Default)]
struct StartupFixture<'a> {
    queue: Option<&'a Path>,
    settings: Option<&'a str>,
    connections: Option<&'a str>,
    connections_error: Option<&'a str>,
    keymap: Option<KeymapFixture<'a>>,
    hotlist: Option<&'a str>,
    clock: Option<Arc<dyn Clock>>,
}

fn open_inner(root: &Path, startup: StartupFixture<'_>) -> IsolatedApp {
    let stores = tempfile::tempdir().expect("store tempdir");
    let private_queue = stores.path().join("queue");
    let settings = stores.path().join("settings.toml");
    let keymap = stores.path().join("keymap.toml");
    let connections = stores.path().join("connections.toml");
    let hotlist = stores.path().join("hotlist.toml");
    let saved_searches = stores.path().join("saved-searches.json");
    let known_hosts = stores.path().join("known_hosts");
    std::fs::write(&known_hosts, "").expect("write isolated known_hosts fixture");
    if let Some(source) = startup.settings {
        std::fs::write(&settings, source).expect("write isolated settings fixture");
    }
    match startup.keymap {
        Some(KeymapFixture::File(source)) => {
            std::fs::write(&keymap, source).expect("write isolated keymap fixture")
        }
        Some(KeymapFixture::Directory) => {
            std::fs::create_dir(&keymap).expect("unreadable keymap fixture")
        }
        None => {}
    }
    if let Some(source) = startup.connections {
        std::fs::write(&connections, source).expect("write isolated connections fixture");
    }
    if let Some(source) = startup.hotlist {
        std::fs::write(&hotlist, source).expect("write isolated hotlist fixture");
    }

    // macOS reports a change to a folder a moment after it happened, also to a
    // watcher that started later: let the news about the fixture pass first.
    if cfg!(target_os = "macos") {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }

    let guard = env_lock();
    let _queue_var = scoped_var(
        QUEUE_DIR_ENV,
        Some(startup.queue.unwrap_or(&private_queue).as_os_str()),
    );
    // A path that does not exist: the shipped defaults, which is what a clean
    // checkout gives on every machine — never the developer's real
    // settings.toml.
    let _settings_var = scoped_var(SETTINGS_FILE_ENV, Some(settings.as_os_str()));
    let _keymap_var = scoped_var("QUICKTHORN_KEYMAP_FILE", Some(keymap.as_os_str()));
    let _connections_var = scoped_var(CONNECTIONS_FILE_ENV, Some(connections.as_os_str()));
    let _hotlist_var = scoped_var(HOTLIST_FILE_ENV, Some(hotlist.as_os_str()));
    let _saved_searches_var = scoped_var(SAVED_SEARCHES_FILE_ENV, Some(saved_searches.as_os_str()));
    let suggestions = stores.path().join("folder-suggestions.toml");
    let _suggestions_var = scoped_var(
        "QUICKTHORN_FOLDER_SUGGESTIONS_FILE",
        Some(suggestions.as_os_str()),
    );
    let _suggestions_trace_var = scoped_var("QUICKTHORN_SUGGESTIONS_TRACE", None);
    let _known_hosts_var = scoped_var("QUICKTHORN_SFTP_KNOWN_HOSTS", Some(known_hosts.as_os_str()));
    let _credentials_var = scoped_var(
        "QUICKTHORN_FAKE_CREDENTIALS",
        Some(std::ffi::OsStr::new("1")),
    );
    let connections = match startup.connections_error {
        Some(reason) => Err(reason.into()),
        None => crate::connections_file::resolve_connections_store(),
    };
    let shell = ShellState::open_with_clock(
        root,
        connections,
        startup
            .clock
            .unwrap_or_else(|| Arc::new(quickthorn_core::SystemClock)),
    )
    .expect("open");
    shell.with_workspace_mut(|ws, _| {
        ws.set_managed_store(ManagedStore::at(stores.path().join("managed")));
        ws.set_drive_cache(DriveCache::new(Box::new(WithoutNetworkShares(
            DriveCache::native(),
        ))));
    });
    drop(_credentials_var);
    drop(_suggestions_trace_var);
    drop(_suggestions_var);
    drop(_known_hosts_var);
    drop(_saved_searches_var);
    drop(_hotlist_var);
    drop(_connections_var);
    drop(_settings_var);
    drop(_keymap_var);
    drop(_queue_var);
    drop(guard);

    // Both panes list asynchronously; a test acting on rows or the cursor
    // right after open races that listing on a loaded host (CI).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !shell.with_workspace(|ws, _, _| {
        [
            quickthorn_api::PaneSide::Left,
            quickthorn_api::PaneSide::Right,
        ]
        .into_iter()
        .all(|side| {
            ws.column(side)
                .active()
                .file()
                .map_or(true, |tab| tab.session().is_complete())
        })
    }) && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    IsolatedApp {
        app: App::new(shell),
        _stores: stores,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use quickthorn_api::{Query, QueryResult};

    use quickthorn_platform::credentials::CredentialStore;

    use super::{
        open_isolated_app, open_isolated_app_with_connections,
        open_isolated_app_with_connections_error,
    };

    #[test]
    fn task_1_1_startup_attaches_injected_connections_without_blocking_browse() {
        let root = tempfile::tempdir().expect("root");
        let app = open_isolated_app_with_connections(
            root.path(),
            Some(
                r#"[[connection]]
nickname = "lab-discriminating"
kind = "sftp"
host = "fixture.example"
port = 2222
username = "tester"
remote_root = "/srv"
auto_reconnect = true
"#,
            ),
        );

        app.shell().with_workspace(|ws, registry, keymap| {
            assert!(matches!(
                quickthorn_core::handle_query(Some(ws), registry, keymap, Query::Workspace),
                Ok(QueryResult::Workspace(_))
            ));
            let QueryResult::Connections(rows) =
                quickthorn_core::handle_query(Some(ws), registry, keymap, Query::Connections)
                    .expect("connections query")
            else {
                panic!("expected connections result");
            };
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].nickname, "lab-discriminating");
            assert_eq!(rows[0].host, "fixture.example");
        });
    }

    #[test]
    fn task_1_1_missing_and_malformed_connections_do_not_stop_browse() {
        let root = tempfile::tempdir().expect("root");
        let missing = open_isolated_app_with_connections(root.path(), None);
        missing.shell().with_workspace(|ws, registry, keymap| {
            let result =
                quickthorn_core::handle_query(Some(ws), registry, keymap, Query::Connections)
                    .expect("missing file is an empty list");
            assert!(matches!(result, QueryResult::Connections(rows) if rows.is_empty()));
        });

        let malformed = open_isolated_app_with_connections(root.path(), Some("not valid = ["));
        malformed.shell().with_workspace(|ws, registry, keymap| {
            assert!(matches!(
                quickthorn_core::handle_query(Some(ws), registry, keymap, Query::Workspace),
                Ok(QueryResult::Workspace(_))
            ));
            assert!(
                quickthorn_core::handle_query(Some(ws), registry, keymap, Query::Connections)
                    .is_err()
            );
        });
    }

    #[test]
    fn task_1_1_fake_credential_switch_uses_an_empty_in_memory_store() {
        let root = tempfile::tempdir().expect("root");
        let app = open_isolated_app(root.path());
        app.shell().with_workspace(|ws, _, _| {
            let service = "quickthorn.test.fake-only";
            let account = "task-1.1";
            ws.credentials()
                .set(service, account, "fixture-secret")
                .expect("workspace writes fake");
            assert_eq!(
                app.shell()
                    .fake_credentials()
                    .expect("retained fake handle")
                    .get(service, account)
                    .expect("retained handle sees workspace write"),
                "fixture-secret"
            );
        });
    }

    #[test]
    fn task_1_1_connection_resolution_failure_is_retained_for_manager_diagnostics() {
        let root = tempfile::tempdir().expect("root");
        let reason = "platform connection data directory unavailable";
        let app = open_isolated_app_with_connections_error(root.path(), reason);
        assert_eq!(app.shell().connections_error(), Some(reason));
        assert!(app.workspace_snapshot().is_ok(), "browse still starts");
    }

    #[test]
    fn task_2_3_isolated_app_pins_connections_hotlist_known_hosts_and_fake_credentials() {
        let root = tempfile::tempdir().expect("root");
        let app = open_isolated_app(root.path());

        assert!(app.connections_path().starts_with(app.stores_path()));
        assert!(app.hotlist_path().starts_with(app.stores_path()));
        assert!(app.known_hosts_path().starts_with(app.stores_path()));
        assert!(app.known_hosts_path().is_file());
        app.shell().with_workspace(|ws, _, _| {
            let service = "quickthorn.test\0isolated-fake";
            ws.credentials()
                .set(service, "task-1.2", "fixture-secret")
                .expect("isolated fake set");
            assert_eq!(
                ws.credentials()
                    .get(service, "task-1.2")
                    .expect("isolated fake get"),
                "fixture-secret"
            );
            ws.credentials()
                .delete(service, "task-1.2")
                .expect("isolated fake cleanup");
        });
        app.shell().with_workspace(|ws, registry, keymap| {
            let result =
                quickthorn_core::handle_query(Some(ws), registry, keymap, Query::Connections)
                    .expect("private missing connections file is an empty result");
            assert!(matches!(result, QueryResult::Connections(rows) if rows.is_empty()));
        });
    }

    #[test]
    fn task_1_2_parallel_opens_use_distinct_store_sets() {
        let root = tempfile::tempdir().expect("root");
        let root = Arc::new(root);
        let barrier = Arc::new(Barrier::new(3));
        let mut workers = Vec::new();

        for secret in ["first-secret", "second-secret"] {
            let root = Arc::clone(&root);
            let barrier = Arc::clone(&barrier);
            workers.push(std::thread::spawn(move || {
                barrier.wait();
                let app = open_isolated_app(root.path());
                app.shell().with_workspace(|ws, _, _| {
                    let service = "quickthorn.test.parallel";
                    let account = "same-account";
                    ws.credentials()
                        .set(service, account, secret)
                        .expect("parallel fake set");
                    barrier.wait();
                    let read_back = app
                        .shell()
                        .fake_credentials()
                        .expect("retained worker fake")
                        .get(service, account)
                        .expect("retained fake sees its workspace write");
                    (
                        ws.connection_store()
                            .expect("attached connection store")
                            .path()
                            .to_path_buf(),
                        ws.hotlist_store()
                            .expect("attached hotlist store")
                            .path()
                            .to_path_buf(),
                        app.shell()
                            .known_hosts_path()
                            .expect("retained known_hosts")
                            .to_path_buf(),
                        read_back,
                    )
                })
            }));
        }
        barrier.wait();
        barrier.wait();

        let first = workers.remove(0).join().expect("first open");
        let second = workers.remove(0).join().expect("second open");
        assert_ne!(first.0, second.0);
        assert_ne!(first.1, second.1);
        assert_ne!(first.2, second.2);
        assert_eq!(first.3, "first-secret");
        assert_eq!(second.3, "second-secret");
    }

    /// Structural: this module is the only place in the crate's *tests* that
    /// constructs a shell.
    ///
    /// F40 was not a bug in any one test — it was a helper (`open_app`) that
    /// opened with no lock and no overrides, used by tests that had no idea
    /// they were touching the environment at all. Nothing in the suite could
    /// have caught it: the tests that failed were the innocent ones, they
    /// failed intermittently, and they named a cursor index rather than a
    /// queue directory. Only a structural rule keeps that from coming back.
    ///
    /// Production code is exempt by construction: the scan starts at each
    /// file's first `#[cfg(test)]` marker, so `main.rs`'s real open and the
    /// `state.rs` implementation are never looked at.
    ///
    /// The rule is a ban on the token `::open` rather than on one spelling of
    /// the call. `quickthorn-desktop`'s equivalent guard was first written as a
    /// literal match and a review walked past it four different ways in as
    /// many minutes — an alias import, a qualified path, extra spacing, and a
    /// function-pointer binding. Whitespace is stripped before matching, so a
    /// call broken across lines is caught too.
    #[test]
    fn only_test_support_opens_a_shell_in_tests() {
        let src = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        let helper = src.join("test_support.rs");
        // Assembled from parts so the search is not an offender in its own scan.
        let needle = concat!("::", "open");
        // The one sanctioned continuation: `open_isolated_app` and
        // `open_isolated_app_with_queue` are this module's own API. Anything
        // else spelled `::open…` gets a shell without pinning its stores.
        let sanctioned = "_isolated";

        let mut offenders = Vec::new();
        let mut scanned = 0usize;
        let mut saw_helper = false;

        let mut stack = vec![src.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("the crate must have a src directory") {
                let entry = entry.expect("readable directory entry");
                let path = entry.path();
                if entry.file_type().expect("file type").is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                if path == helper {
                    saw_helper = true;
                    continue;
                }

                scanned += 1;
                let text = std::fs::read_to_string(&path).expect("readable module");
                // Test regions only — everything from the first `#[cfg(test)]`
                // on. What production does with its own environment is
                // production's business.
                let Some(marker) = text.find("#[cfg(test)]") else {
                    continue;
                };
                let dense = code_only(&text[marker..]);
                let mut hits: Vec<String> = Vec::new();
                let mut rest = dense.as_str();
                while let Some(at) = rest.find(needle) {
                    let after = &rest[at + needle.len()..];
                    if !after.starts_with(sanctioned) {
                        hits.push(format!(
                            "{needle}{}",
                            after.chars().take(24).collect::<String>()
                        ));
                    }
                    rest = &rest[at + needle.len()..];
                }
                if !hits.is_empty() {
                    offenders.push(format!(
                        "{}: {hits:?}",
                        path.strip_prefix(src).unwrap_or(&path).display()
                    ));
                }
            }
        }

        assert!(
            saw_helper,
            "the scan never found src/test_support.rs under {}",
            src.display()
        );
        assert!(
            scanned > 1,
            "the crate has more than one module; found {scanned}"
        );
        assert!(
            offenders.is_empty(),
            "these modules construct a shell inside a test region instead of going through \
             `test_support`, which pins every ambient store path per call under \
             the one process-wide environment lock. An unpinned open races every other test \
             in the binary, writes the developer's real ~/.local/share/quickthorn/queue, and reads \
             their real settings, connections, and hotlist (F40). \
             Found: {offenders:?}"
        );
    }

    /// Source with comments, string literals and whitespace removed.
    ///
    /// Comments and string literals both discuss the token being searched for
    /// — this module's own doc comments do it repeatedly — and a mention is
    /// not a call. Whitespace removal makes the scan indifferent to spacing
    /// and to a call split across lines.
    fn code_only(text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(chars.len());
        let (mut index, mut line_comment, mut block_comment, mut string) = (0, false, false, false);

        while index < chars.len() {
            let here = chars[index];
            let next = chars.get(index + 1).copied();
            if line_comment {
                if here == '\n' {
                    line_comment = false;
                }
                index += 1;
            } else if block_comment {
                if here == '*' && next == Some('/') {
                    block_comment = false;
                    index += 2;
                } else {
                    index += 1;
                }
            } else if string {
                if here == '\\' {
                    index += 2;
                } else {
                    if here == '"' {
                        string = false;
                    }
                    index += 1;
                }
            } else if here == '/' && next == Some('/') {
                line_comment = true;
                index += 2;
            } else if here == '/' && next == Some('*') {
                block_comment = true;
                index += 2;
            } else if here == '"' {
                string = true;
                index += 1;
            } else {
                if !here.is_whitespace() {
                    out.push(here);
                }
                index += 1;
            }
        }
        out
    }
}
