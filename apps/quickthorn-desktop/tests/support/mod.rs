//! Per-test isolation for integration tests that open a real [`ShellState`].
//!
//! # The bug this exists to prevent
//!
//! `ShellState::open` resolves eight ambient paths from the environment, and
//! falls back to the *platform data directory* for each one when the matching
//! variable is unset (`session_file.rs`, `settings_file.rs`, `keymap_file.rs`,
//! `hotlist_file.rs`, `saved_searches_file.rs`, `queue_dir.rs`). A test that opens a shell without setting them therefore
//! attaches the developer's real `~/.local/share/quickthorn/session.toml`,
//! `Workspace::open_from_session` restores *their* tabs instead of opening on
//! the fixture root, and the shell's `Drop` flushes the fixture's tempdir paths
//! back into that same real file. The suite then fails on the next run against
//! tabs pointing at `/tmp` directories that no longer exist — it poisons the
//! machine and then trips over its own poison (F62).
//!
//! So every open in this package's integration tests goes through
//! [`open_isolated`] (or a sibling), which points all eight variables at paths
//! under a tempdir **owned by the returned handle**. Nothing this module opens
//! reads or writes anything under the user's data directory.
//!
//! The crate's own unit tests need the same thing and cannot see this module
//! (an integration test binary and the lib are separate crates), so they have
//! a counterpart in `src/test_support.rs`. Both take the *same* lock, from
//! [`quickthorn_testkit::env`] — one process-wide claim on `std::env`, rather than
//! the per-module statics that let two "locked" tests race each other (F40).
//!
//! # Why per-call tempdirs and not one per binary
//!
//! `std::env::set_var` is process-global but the tests in one binary run in
//! parallel threads. Pointing a whole binary at a single session file would
//! reintroduce the same bug one scale down: test A's `Drop` flushes its tabs,
//! test B's open restores them. Each call here gets its own tempdir, so no
//! two shells in a binary can ever see each other's session.
//!
//! # Why the lock is only held across the open
//!
//! The environment is read once, inside `ShellState::open`; everything
//! afterwards (including the `Drop` flush) uses the store handles that open
//! captured. So the critical section is exactly the open call, and the suite
//! is not serialised — tests still run their assertions concurrently.
//!
//! [`env_lock`] is **reentrant per thread**, so a test that brackets its own
//! environment mutation with it may still call these helpers inside that
//! bracket without deadlocking.

#![allow(dead_code)]
#![allow(clippy::expect_used)]

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::Path;

use quickthorn_desktop::connections_file::CONNECTIONS_FILE_ENV;
use quickthorn_desktop::hotlist_file::HOTLIST_FILE_ENV;
use quickthorn_desktop::keymap_file::KEYMAP_FILE_ENV;
use quickthorn_desktop::queue_dir::QUEUE_DIR_ENV;
use quickthorn_desktop::saved_searches_file::SAVED_SEARCHES_FILE_ENV;
use quickthorn_desktop::session_file::SESSION_FILE_ENV;
use quickthorn_desktop::settings_file::SETTINGS_FILE_ENV;
use quickthorn_desktop::ShellState;
use tempfile::TempDir;

pub use quickthorn_testkit::env::env_lock;

/// A shell whose ambient stores live in a tempdir it owns.
///
/// Derefs to [`ShellState`], so it can be handed to anything taking
/// `&ShellState`. Field order is load-bearing: Rust drops struct fields in
/// declaration order, so the shell (and its session flush) is gone before the
/// tempdir it writes into is removed.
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

/// Open a shell on `root` with every ambient store isolated, including a
/// private queue directory.
pub fn open_isolated(root: &Path) -> IsolatedShell {
    open_isolated_inner(root, QueueChoice::Private)
}

/// Open a shell on `root` with a caller-supplied queue directory.
///
/// For tests that seed or inspect the journal. Session, settings and keymap
/// are still isolated under a private tempdir.
pub fn open_isolated_with_queue(root: &Path, queue: &Path) -> IsolatedShell {
    open_isolated_with_queue_env(root, Some(queue.as_os_str()))
}

/// Open a shell on `root` with `QUICKTHORN_QUEUE_DIR` set to exactly `queue` — or
/// left unset when `None`, so queue location falls through to the platform
/// default.
///
/// The raw-value form exists for the two tests that assert on queue *path
/// policy* itself (an unset variable, and an empty one). They redirect the
/// platform data directory (`XDG_DATA_HOME` on Linux) themselves and hold
/// [`env_lock`] across both that and this call; connections, session,
/// settings, keymap and hotlist stay isolated under a private tempdir regardless.
pub fn open_isolated_with_queue_env(root: &Path, queue: Option<&OsStr>) -> IsolatedShell {
    open_isolated_inner(root, QueueChoice::Exactly(queue))
}

enum QueueChoice<'a> {
    /// A queue under this shell's own tempdir.
    Private,
    /// Exactly this value, or unset for `None`.
    Exactly(Option<&'a OsStr>),
}

fn open_isolated_inner(root: &Path, queue: QueueChoice<'_>) -> IsolatedShell {
    let stores = tempfile::tempdir().expect("isolated store tempdir");

    // Deliberately paths that do not exist yet. A missing session file opens
    // both panes on `root` (which is what these tests want to observe), and
    // missing settings/keymap files mean the shipped defaults, and a missing
    // hotlist is empty — the same starting point a clean checkout gives, on
    // every machine.
    let session = stores.path().join("session.toml");
    let connections = stores.path().join("connections.toml");
    let settings = stores.path().join("settings.toml");
    let keymap = stores.path().join("keymap.toml");
    let hotlist = stores.path().join("hotlist.toml");
    let suggestions = stores.path().join("folder-suggestions.toml");
    let saved_searches = stores.path().join("saved-searches.json");
    let private_queue = stores.path().join("queue");

    let guard = env_lock();
    let previous = [
        CONNECTIONS_FILE_ENV,
        SESSION_FILE_ENV,
        SETTINGS_FILE_ENV,
        KEYMAP_FILE_ENV,
        HOTLIST_FILE_ENV,
        quickthorn_core::suggestions::ENV_FILE,
        "QUICKTHORN_SUGGESTIONS_TRACE",
        SAVED_SEARCHES_FILE_ENV,
        QUEUE_DIR_ENV,
    ]
    .map(|key| (key, std::env::var_os(key)));

    std::env::set_var(CONNECTIONS_FILE_ENV, &connections);
    std::env::set_var(SESSION_FILE_ENV, &session);
    std::env::set_var(SETTINGS_FILE_ENV, &settings);
    std::env::set_var(KEYMAP_FILE_ENV, &keymap);
    std::env::set_var(HOTLIST_FILE_ENV, &hotlist);
    std::env::set_var(quickthorn_core::suggestions::ENV_FILE, &suggestions);
    std::env::remove_var("QUICKTHORN_SUGGESTIONS_TRACE");
    std::env::set_var(SAVED_SEARCHES_FILE_ENV, &saved_searches);
    match queue {
        QueueChoice::Private => std::env::set_var(QUEUE_DIR_ENV, &private_queue),
        QueueChoice::Exactly(Some(value)) => std::env::set_var(QUEUE_DIR_ENV, value),
        QueueChoice::Exactly(None) => std::env::remove_var(QUEUE_DIR_ENV),
    }

    // Never browse the real LAN from tests (multicast on the developer's
    // network, and a Windows firewall prompt per rebuilt test binary). Left
    // set: the continuous-discovery worker outlives `open`.
    std::env::set_var(quickthorn_platform::discovery::LAN_DISCOVERY_ENV, "off");
    let opened = ShellState::open(root);

    for (key, value) in previous {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
    drop(guard);

    IsolatedShell {
        shell: opened.expect("shell must open"),
        _stores: stores,
    }
}
