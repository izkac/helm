//! Per-test isolation for integration tests that open a real [`ShellState`].
//!
//! `ShellState::open` reads `QUICKTHORN_QUEUE_DIR`, `QUICKTHORN_SETTINGS_FILE`,
//! `QUICKTHORN_CONNECTIONS_FILE`, and `QUICKTHORN_HOTLIST_FILE`, falling back to the
//! platform data directory for whichever is unset. This package's test
//! binaries used to roll their own helper and their own
//! `static ENV_LOCK`, and one of them (`settings_keymap_reuse.rs`) pinned only
//! the settings file — so every run created and deleted a write probe inside
//! the developer's real `~/.local/share/quickthorn/queue` and replayed their real
//! `queue.jsonl`.
//!
//! This is the same shape `quickthorn-desktop`'s `tests/support/mod.rs` has, and it
//! takes the same lock, from [`quickthorn_testkit::env`]: one process-wide claim on
//! `std::env` instead of one static per file. Per-call tempdirs mean no two
//! shells in a binary can see each other's queue, and the lock is held only
//! across the open, so the suite is not serialised.

#![allow(dead_code)]
#![allow(clippy::expect_used)]

use std::ops::Deref;
use std::path::Path;

use quickthorn_testkit::env::scoped_var;
use quickthorn_tui::connections_file::CONNECTIONS_FILE_ENV;
use quickthorn_tui::hotlist_file::HOTLIST_FILE_ENV;
use quickthorn_tui::queue_dir::QUEUE_DIR_ENV;
use quickthorn_tui::settings_file::SETTINGS_FILE_ENV;
use quickthorn_tui::ShellState;
use tempfile::TempDir;

pub use quickthorn_testkit::env::env_lock;

/// A shell whose ambient stores live in a tempdir it owns.
///
/// Derefs to [`ShellState`] so it stands in wherever one stood before. Field
/// order is load-bearing: Rust drops struct fields in declaration order, so
/// the shell (and the queue engine inside it) is gone before the directory its
/// journal lives in is removed.
pub struct IsolatedShell {
    shell: ShellState,
    _stores: TempDir,
}

impl Deref for IsolatedShell {
    type Target = ShellState;

    fn deref(&self) -> &ShellState {
        &self.shell
    }
}

/// Open a shell on `root` with private ambient store paths.
pub fn open_isolated(root: &Path) -> IsolatedShell {
    open_inner(root, None, None, None, None).expect("shell must open")
}

/// Open a shell on `root` against caller-supplied stores.
///
/// `None` for either caller-selectable path means a private path under this
/// shell's own tempdir — never the platform default, which is the whole point.
pub fn open_isolated_with(
    root: &Path,
    queue: Option<&Path>,
    settings: Option<&Path>,
) -> IsolatedShell {
    open_inner(root, queue, settings, None, None).expect("shell must open")
}

/// Open a shell against a caller-supplied hotlist file while keeping every
/// other ambient store private.
pub fn open_isolated_with_hotlist(root: &Path, hotlist: &Path) -> IsolatedShell {
    open_inner(root, None, None, Some(hotlist), None).expect("shell must open")
}

/// Open the real shell with a caller-pinned trust file and private stores.
pub fn open_isolated_with_known_hosts(root: &Path, known_hosts: &Path) -> IsolatedShell {
    open_inner(root, None, None, None, Some(known_hosts)).expect("shell must open")
}

/// As [`open_isolated_with`], but hands back the open result.
///
/// For the tests that assert a shell still opens when its queue directory is
/// unusable — the failure is the subject, so it must not be an `expect`.
pub fn try_open_isolated_with(
    root: &Path,
    queue: Option<&Path>,
    settings: Option<&Path>,
) -> Result<IsolatedShell, quickthorn_tui::ShellError> {
    open_inner(root, queue, settings, None, None)
}

fn open_inner(
    root: &Path,
    queue: Option<&Path>,
    settings: Option<&Path>,
    hotlist: Option<&Path>,
    known_hosts: Option<&Path>,
) -> Result<IsolatedShell, quickthorn_tui::ShellError> {
    let stores = tempfile::tempdir().expect("store tempdir");
    let private_queue = stores.path().join("queue");
    // A settings path that does not exist: the shipped defaults, which is what
    // a clean checkout gives on every machine.
    let private_settings = stores.path().join("settings.toml");
    let private_keymap = stores.path().join("keymap.toml");
    let private_hotlist = stores.path().join("hotlist.toml");
    let private_connections = stores.path().join("connections.toml");
    let private_known_hosts = stores.path().join("known_hosts");
    let private_saved_searches = stores.path().join("saved-searches.json");
    let private_suggestions = stores.path().join("folder-suggestions.toml");
    std::fs::write(&private_known_hosts, "").expect("write private known_hosts");

    let guard = env_lock();
    let _queue_var = scoped_var(
        QUEUE_DIR_ENV,
        Some(queue.unwrap_or(&private_queue).as_os_str()),
    );
    let _settings_var = scoped_var(
        SETTINGS_FILE_ENV,
        Some(settings.unwrap_or(&private_settings).as_os_str()),
    );
    let _hotlist_var = scoped_var(
        HOTLIST_FILE_ENV,
        Some(hotlist.unwrap_or(&private_hotlist).as_os_str()),
    );
    let _keymap_var = scoped_var("QUICKTHORN_KEYMAP_FILE", Some(private_keymap.as_os_str()));
    let _connections_var = scoped_var(CONNECTIONS_FILE_ENV, Some(private_connections.as_os_str()));
    let _known_hosts_var = scoped_var(
        "QUICKTHORN_SFTP_KNOWN_HOSTS",
        Some(known_hosts.unwrap_or(&private_known_hosts).as_os_str()),
    );
    let _saved_searches_var = scoped_var(
        "QUICKTHORN_SAVED_SEARCHES_FILE",
        Some(private_saved_searches.as_os_str()),
    );
    // Startup attaches the suggestions store; with suggestions off it deletes
    // the store file, so it must never resolve to the developer's real one.
    let _suggestions_var = scoped_var(
        "QUICKTHORN_FOLDER_SUGGESTIONS_FILE",
        Some(private_suggestions.as_os_str()),
    );
    let _suggestions_trace_var = scoped_var("QUICKTHORN_SUGGESTIONS_TRACE", None);
    let _credentials_var = scoped_var(
        "QUICKTHORN_FAKE_CREDENTIALS",
        Some(std::ffi::OsStr::new("1")),
    );
    let opened = ShellState::open(root);
    drop(_credentials_var);
    drop(_suggestions_trace_var);
    drop(_suggestions_var);
    drop(_saved_searches_var);
    drop(_known_hosts_var);
    drop(_connections_var);
    drop(_hotlist_var);
    drop(_keymap_var);
    drop(_settings_var);
    drop(_queue_var);
    drop(guard);

    opened.map(|shell| IsolatedShell {
        shell,
        _stores: stores,
    })
}
