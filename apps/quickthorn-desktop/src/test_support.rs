//! Store-path isolation for this crate's own unit tests.
//!
//! `ShellState::open` resolves eight ambient paths from the environment and
//! falls back to the *platform data directory* for each one that is unset:
//! connections, session, settings, keymap, hotlist, suggestions, saved searches and queue. A unit test that pins only some of
//! them still reaches the developer's real `~/.local/share/quickthorn` for the rest
//! — which is how the lib suite came to create and delete a write probe in the
//! user's real queue directory, and to replay their real `queue.jsonl`, on
//! every `cargo test -p quickthorn-desktop --lib` (review finding 4).
//!
//! The integration tests have their own copy of this idea in
//! `tests/support/mod.rs`; they must, because an integration test binary
//! cannot see a crate-private module. Both take the *same* lock, from
//! [`quickthorn_testkit::env`], so there is one process-wide claim on `std::env`
//! rather than one per module.

use std::ffi::OsStr;
use std::path::Path;

use quickthorn_testkit::env::{scoped_var, ScopedVar};

use crate::connections_file::CONNECTIONS_FILE_ENV;
use crate::hotlist_file::HOTLIST_FILE_ENV;
use crate::keymap_file::KEYMAP_FILE_ENV;
use crate::queue_dir::QUEUE_DIR_ENV;
use crate::saved_searches_file::SAVED_SEARCHES_FILE_ENV;
use crate::session_file::SESSION_FILE_ENV;
use crate::settings_file::SETTINGS_FILE_ENV;

/// Every store path `ShellState::open` reads, and where it lives under a
/// pinned directory.
fn store_paths(dir: &Path) -> [(&'static str, std::path::PathBuf); 8] {
    [
        (CONNECTIONS_FILE_ENV, dir.join("connections.toml")),
        (SESSION_FILE_ENV, dir.join("session.toml")),
        (SETTINGS_FILE_ENV, dir.join("settings.toml")),
        (KEYMAP_FILE_ENV, dir.join("keymap.toml")),
        (HOTLIST_FILE_ENV, dir.join("hotlist.toml")),
        (
            quickthorn_core::suggestions::ENV_FILE,
            dir.join("folder-suggestions.toml"),
        ),
        (SAVED_SEARCHES_FILE_ENV, dir.join("saved-searches.json")),
        (QUEUE_DIR_ENV, dir.join("queue")),
    ]
}

/// Restores every variable it changed, on drop.
///
/// Returned rather than left set, because a test binary is one process: a
/// helper that sets variables and never puts them back leaks its choices
/// into every test that runs after it in that binary.
#[must_use]
pub(crate) struct PinnedStores(#[allow(dead_code)] Vec<ScopedVar>);

/// Point all eight store paths inside `dir`, whatever they were set to.
///
/// Call while holding `quickthorn_testkit::env::env_lock`.
pub(crate) fn pin_stores_in(dir: &Path) -> PinnedStores {
    PinnedStores(
        store_paths(dir)
            .into_iter()
            .map(|(key, path)| scoped_var(key, Some(path.as_os_str())))
            .chain(std::iter::once(scoped_var(
                "QUICKTHORN_SUGGESTIONS_TRACE",
                None,
            )))
            .collect(),
    )
}

/// Real shell startup with every store owned by the caller's fixture.
pub(crate) fn open_isolated(root: &Path, stores: &Path) -> crate::ShellState {
    let _guard = quickthorn_testkit::env::env_lock();
    let _pinned = pin_stores_in(stores);
    crate::ShellState::open(root).expect("isolated desktop shell must open")
}

/// Point only the *unset* store paths inside `dir`, leaving any the caller
/// deliberately chose alone.
///
/// This is the shape the shared `workspace_at` helper needs: several tests set
/// `QUICKTHORN_SETTINGS_FILE` themselves and then open through it, and clobbering
/// their choice would quietly test the wrong thing. Everything they did not
/// pin still has to come from somewhere other than the developer's data
/// directory, which is what this supplies.
///
/// Call while holding `quickthorn_testkit::env::env_lock`.
pub(crate) fn fill_unset_stores_in(dir: &Path) -> PinnedStores {
    PinnedStores(
        store_paths(dir)
            .into_iter()
            .filter(|(key, _)| {
                std::env::var_os(key).is_none_or(|value| value.as_os_str() == OsStr::new(""))
            })
            .map(|(key, path)| scoped_var(key, Some(path.as_os_str())))
            .chain(std::iter::once(scoped_var(
                "QUICKTHORN_SUGGESTIONS_TRACE",
                None,
            )))
            .collect(),
    )
}
