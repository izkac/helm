//! External store observation, separate from the event pump and search queries.
use tauri::{AppHandle, Emitter, Manager};

use crate::state::ShellState;

pub(crate) const CHANNEL: &str = "quickthorn://favorites";

pub(crate) fn spawn(app: AppHandle) {
    let publisher = app.clone();
    app.state::<ShellState>()
        .set_favorites_notifier(std::sync::Arc::new(move || {
            let _ = publisher.emit(CHANNEL, ());
        }));
    if let Err(error) = std::thread::Builder::new()
        .name("quickthorn-favorites-watch".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            // The shared publication seam emits after accepting the cache,
            // exactly as it does for local save/remove/Undo.
            observe(&app.state::<ShellState>());
        })
    {
        eprintln!("quickthorn-desktop: could not observe external favorites changes: {error}");
    }
}

/// Preparation/publication holds the workspace lock; stat/read/validation does not.
/// The stamp check skips unchanged documents. A missed invalidation is recoverable
/// through Hotlist and FolderSearch, whose reads remain entirely cached.
pub(crate) fn observe(state: &ShellState) -> bool {
    crate::bridge::observe_favorites(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_api::{Command, Query, QueryResult};

    #[test]
    fn local_publication_notifies_even_when_the_watcher_stamp_already_matches() {
        use std::sync::{Arc, Mutex};
        let root = tempfile::tempdir().expect("root");
        let stores = tempfile::tempdir().expect("stores");
        let state = Arc::new(crate::test_support::open_isolated(
            root.path(),
            stores.path(),
        ));
        let observations = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&observations);
        let weak_state = Arc::downgrade(&state);
        state.set_favorites_notifier(Arc::new(move || {
            // A query from the subscriber proves publication released the lock.
            let state = weak_state.upgrade().expect("live state");
            observed
                .lock()
                .expect("observations")
                .push(crate::bridge::ask(&state, Query::hotlist()).expect("published cache"));
        }));
        let execute = |id: &str, args| {
            crate::bridge::dispatch(
                &state,
                Command::Execute {
                    binding_chord: None,
                    id: id.into(),
                    args,
                },
            )
        };
        let receipt = execute("hotlist.add", serde_json::Value::Null).expect("own save");
        let Some(QueryResult::FavoriteMutation(receipt)) = receipt else {
            panic!("receipt")
        };
        assert!(
            !observe(&state),
            "local publication already accepted the disk stamp"
        );
        let seen = observations.lock().expect("observations");
        assert_eq!(
            seen.len(),
            1,
            "own save must notify without a watcher transition"
        );
        let QueryResult::Hotlist(page) = &seen[0] else {
            panic!("hotlist")
        };
        assert_eq!(page.entries[0].id, receipt.record_id.clone().expect("id"));
        drop(seen);
        let removed = execute("hotlist.remove", serde_json::json!({"mutation": {"kind": "remove", "id": receipt.record_id}, "expected_revision": receipt.revision})).expect("remove");
        assert_eq!(observations.lock().expect("observations").len(), 2);
        let QueryResult::Hotlist(page) =
            crate::bridge::ask(&state, Query::hotlist()).expect("cache")
        else {
            panic!("page")
        };
        let last = observations
            .lock()
            .expect("observations")
            .last()
            .cloned()
            .expect("notification");
        assert_eq!(last, QueryResult::Hotlist(page));
        execute("hotlist.go", serde_json::json!({"id":"missing"})).expect_err("refusal");
        assert_eq!(
            observations.lock().expect("observations").len(),
            2,
            "nonmutating refusal must not invalidate"
        );
        let Some(QueryResult::FavoriteMutation(removed)) = removed else {
            panic!("remove receipt")
        };
        execute("hotlist.undo", serde_json::json!({"mutation": {"kind":"undo", "token":removed.undo_token.expect("undo token")}, "expected_revision":removed.revision})).expect("undo");
        let seen = observations.lock().expect("observations");
        assert_eq!(
            seen.len(),
            3,
            "Undo must publish its accepted local cache too"
        );
        let QueryResult::Hotlist(restored) = &seen[2] else {
            panic!("restored")
        };
        assert_eq!(
            restored.entries[0].id,
            receipt.record_id.expect("original stable id")
        );
    }

    #[test]
    fn external_observation_refreshes_cached_queries_and_recovers_invalid_storage() {
        let _environment = quickthorn_testkit::env::env_lock();
        let directory = tempfile::tempdir().expect("fixture");
        let _stores = crate::test_support::pin_stores_in(directory.path());
        let root = directory.path().join("root");
        std::fs::create_dir(&root).expect("root");
        let state = ShellState::open(&root).expect("shell");
        crate::bridge::dispatch(
            &state,
            Command::Execute {
                binding_chord: None,
                id: "hotlist.add".into(),
                args: serde_json::Value::Null,
            },
        )
        .expect("add");
        let QueryResult::Hotlist(before) =
            crate::bridge::ask(&state, Query::hotlist()).expect("cached")
        else {
            panic!("hotlist")
        };
        let store = quickthorn_core::FavoriteStore::at(directory.path().join("hotlist.toml"));
        store
            .upsert(
                "External",
                quickthorn_vfs::VPath::parse("/external").expect("path"),
            )
            .expect("other writer");
        assert_eq!(
            crate::bridge::ask(&state, Query::hotlist()).expect("cached"),
            QueryResult::Hotlist(before.clone())
        );
        assert!(observe(&state));
        assert!(!observe(&state), "unchanged stamp does not invalidate");
        let QueryResult::Hotlist(updated) =
            crate::bridge::ask(&state, Query::hotlist()).expect("updated")
        else {
            panic!("hotlist")
        };
        assert_eq!(updated.total, 2);
        assert_ne!(updated.revision, before.revision);
        let bytes = std::fs::read(store.path()).expect("valid bytes");
        std::fs::write(store.path(), "version=2\nbroken=[").expect("external invalid edit");
        assert!(observe(&state));
        let QueryResult::Hotlist(failed) =
            crate::bridge::ask(&state, Query::hotlist()).expect("last valid")
        else {
            panic!("hotlist")
        };
        assert_eq!(failed.entries, updated.entries);
        assert!(!failed.mutations_available);
        std::fs::write(store.path(), bytes).expect("repair");
        assert!(observe(&state));
        let QueryResult::Hotlist(recovered) =
            crate::bridge::ask(&state, Query::hotlist()).expect("recovered")
        else {
            panic!("hotlist")
        };
        assert!(recovered.mutations_available);
        assert_eq!(recovered.entries, updated.entries);
    }
}
