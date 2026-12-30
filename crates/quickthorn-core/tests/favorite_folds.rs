//! favorites-only-picker 2.1-2.2: folded groups are remembered beside the
//! favorites file and never disturb it.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet, HashSet};

use quickthorn_api::{Command, FolderSearchArgs, FolderSearchSource, QueryResult};
use quickthorn_core::favorite_fold_store::{
    FavoriteFoldDiagnostic, FavoriteFoldStore, MAX_FOLDED_GROUPS, MAX_FOLD_FILE_BYTES,
};
use quickthorn_core::{build_registry, handle_command, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

struct Files {
    dir: tempfile::TempDir,
    favorites: FavoriteStore,
    folds: FavoriteFoldStore,
}

/// Groups `g-0`..`g-n`, each holding one favorite.
fn files(groups: usize) -> Files {
    let dir = tempfile::tempdir().expect("tempdir");
    let favorites = FavoriteStore::at(dir.path().join("my.favorites.toml"));
    let mut body = "version = 2\nrevision = 1\n".to_owned();
    for n in 0..groups {
        body.push_str(&format!(
            "[[group]]\nid = \"g-{n}\"\nname = \"Group {n}\"\n\
             [[favorite]]\nid = \"f-{n}\"\nname = \"Entry {n}\"\ngroup_id = \"g-{n}\"\n\
             [favorite.target]\nkind = \"local\"\nsegments = [{{ kind = \"text\", value = \"e{n}\" }}]\n"
        ));
    }
    std::fs::write(favorites.path(), body).expect("favorites");
    let folds = FavoriteFoldStore::for_favorites(&favorites);
    Files {
        dir,
        favorites,
        folds,
    }
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn change(values: &[&str], folded: bool) -> BTreeMap<String, bool> {
    values.iter().map(|id| ((*id).to_owned(), folded)).collect()
}

fn set(values: &[&str]) -> BTreeSet<String> {
    ids(values).into_iter().collect()
}

fn names(files: &Files) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(files.dir.path())
        .expect("dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("name")
        })
        .collect();
    names.sort();
    names
}

fn workspace(files: &Files) -> Workspace {
    let vfs = FakeVfs::builder()
        .dir("/start")
        .build()
        .with_kind(ProviderKind::Local);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), std::sync::Arc::new(vfs));
    let start = VPath::parse("/start").expect("path");
    let mut ws = Workspace::new(mounts, start.clone(), start).expect("workspace");
    ws.attach_hotlist_store(files.favorites.clone())
        .expect("favorites");
    ws
}

fn fold(ws: &mut Workspace, args: Value) -> Result<(), quickthorn_api::ApiError> {
    execute(ws, "hotlist.fold_groups", args).map(|_| ())
}

fn execute(
    ws: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire");
    handle_command(ws, &build_registry().expect("registry"), command)
}

/// The folded group IDs the outline reports, and its folding diagnostic.
fn shown(ws: &Workspace) -> (BTreeSet<String>, Option<String>) {
    let outline = ws
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            outline: true,
            len: 200,
            ..Default::default()
        })
        .expect("search")
        .outline
        .expect("outline");
    let folded = outline
        .sections
        .into_iter()
        .filter(|section| section.folded)
        .filter_map(|section| section.id)
        .collect();
    (folded, outline.fold_diagnostic)
}

mod store {
    use super::*;

    #[test]
    fn a_missing_file_means_nothing_is_folded_and_creates_nothing() {
        let files = files(1);
        let folds = files.folds.load();
        assert!(folds.folded.is_empty() && folds.diagnostic.is_none());
        assert_eq!(
            files.folds.path().file_name().expect("name"),
            "my.favorites-view.toml"
        );
        assert_eq!(names(&files), ["my.favorites.toml"]);
    }

    #[test]
    fn two_writers_folding_different_groups_keep_both() {
        let files = files(3);
        let other = files.folds.clone();
        files
            .folds
            .update(&change(&["g-0"], true), |_| None)
            .expect("first");
        other
            .update(&change(&["g-2"], true), |_| None)
            .expect("second");
        assert_eq!(files.folds.load().folded, set(&["g-0", "g-2"]));
        other
            .update(&change(&["g-0"], false), |_| None)
            .expect("open");
        assert_eq!(files.folds.load().folded, set(&["g-2"]));
    }

    #[test]
    fn a_change_already_in_effect_writes_nothing() {
        let files = files(1);
        files
            .folds
            .update(&change(&["g-0"], true), |_| None)
            .expect("fold");
        // A rewrite would drop this comment.
        let mut body = std::fs::read_to_string(files.folds.path()).expect("read");
        body.push_str("# kept\n");
        std::fs::write(files.folds.path(), &body).expect("comment");
        files
            .folds
            .update(&change(&["g-0"], true), |_| None)
            .expect("again");
        assert_eq!(
            std::fs::read_to_string(files.folds.path()).expect("read"),
            body
        );
    }

    #[test]
    fn groups_that_are_gone_are_dropped_only_when_the_favorites_are_known() {
        let files = files(2);
        files
            .folds
            .update(&change(&["g-gone", "g-0"], true), |_| None)
            .expect("fold");
        files
            .folds
            .update(&change(&["g-1"], true), |_| None)
            .expect("unknown favorites");
        assert_eq!(files.folds.load().folded, set(&["g-0", "g-1", "g-gone"]));
        let known: HashSet<String> = ids(&["g-0", "g-1"]).into_iter().collect();
        files
            .folds
            .update(&change(&["g-1"], false), |_| Some(known))
            .expect("known");
        assert_eq!(files.folds.load().folded, set(&["g-0"]));
    }

    #[test]
    fn damaged_files_are_set_aside_and_read_as_empty() {
        let too_many: Vec<String> = (0..=MAX_FOLDED_GROUPS)
            .map(|n| format!("\"g-{n}\""))
            .collect();
        for body in [
            "folded_groups = [\"g-0\"]\n".to_owned(),
            "version = 0\n".to_owned(),
            "version = 1\nother = 2\n".to_owned(),
            "version = 1\nfolded_groups = [\"not an id\"]\n".to_owned(),
            "not toml [".to_owned(),
            format!("version = 1\nfolded_groups = [{}]\n", too_many.join(",")),
            format!(
                "version = 1\n# {}\n",
                "x".repeat(MAX_FOLD_FILE_BYTES as usize)
            ),
        ] {
            let files = files(1);
            std::fs::write(files.folds.path(), &body).expect("damaged");
            let folds = files.folds.load();
            assert!(folds.folded.is_empty());
            assert!(matches!(
                folds.diagnostic,
                Some(FavoriteFoldDiagnostic::Corrupt { .. })
            ));
            assert!(!files.folds.path().exists());
            assert_eq!(
                std::fs::read_to_string(files.folds.corrupt_path()).expect("kept"),
                body
            );
            // The next fold starts a fresh file.
            files
                .folds
                .update(&change(&["g-0"], true), |_| None)
                .expect("fold");
            assert_eq!(files.folds.load().folded, set(&["g-0"]));
        }
    }

    #[test]
    fn a_newer_file_is_never_touched() {
        for body in [
            "version = 2\nfuture = [\"g-0\"]\n".to_owned(),
            // Neither its size nor syntax this build cannot read makes it ours.
            format!(
                "version = 2\n# {}\n",
                "x".repeat(MAX_FOLD_FILE_BYTES as usize)
            ),
            "version = 2\nnot toml [".to_owned(),
        ] {
            newer_is_left_alone(&body);
        }
    }

    fn newer_is_left_alone(body: &str) {
        let files = files(1);
        std::fs::write(files.folds.path(), body).expect("newer");
        let newer = FavoriteFoldDiagnostic::Newer { found: 2 };
        assert_eq!(files.folds.load().diagnostic, Some(newer.clone()));
        assert_eq!(
            files.folds.update(&change(&["g-0"], true), |_| None),
            Err(newer)
        );
        assert_eq!(
            std::fs::read_to_string(files.folds.path()).expect("read"),
            body
        );
        assert!(!files.folds.corrupt_path().exists());
    }

    #[test]
    fn the_shipped_example_loads_and_matches_the_favorites_example() {
        let dir = tempfile::tempdir().expect("tempdir");
        let favorites = FavoriteStore::at(dir.path().join("hotlist.toml"));
        std::fs::write(favorites.path(), include_str!("../hotlist.toml.example"))
            .expect("favorites");
        let folds = FavoriteFoldStore::for_favorites(&favorites);
        assert_eq!(folds.path().file_name().expect("name"), "hotlist-view.toml");
        std::fs::write(folds.path(), include_str!("../hotlist-view.toml.example")).expect("folds");
        let loaded = folds.load();
        assert_eq!(loaded.diagnostic, None);
        let groups: BTreeSet<String> = favorites
            .load()
            .expect("favorites")
            .groups()
            .iter()
            .map(|group| group.id.clone())
            .collect();
        assert_eq!(loaded.folded, groups);
    }
}

mod command {
    use super::*;

    /// Specs "Fold survives a restart" and "Folding does not disturb an open
    /// edit".
    #[test]
    fn a_fold_survives_a_restart_and_leaves_favorites_alone() {
        let files = files(3);
        let favorites = std::fs::read(files.favorites.path()).expect("bytes");
        let mut ws = workspace(&files);
        let revision = ws.hotlist().revision();
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-1"]})).expect("fold");
        assert_eq!(shown(&ws), (set(&["g-1"]), None));
        assert_eq!(ws.hotlist().revision(), revision);
        assert_eq!(
            std::fs::read(files.favorites.path()).expect("bytes"),
            favorites
        );
        assert_eq!(shown(&workspace(&files)), (set(&["g-1"]), None));
        fold(&mut ws, json!({"folded": false, "all": true})).expect("open all");
        assert_eq!(shown(&workspace(&files)), (set(&[]), None));
    }

    #[test]
    fn repeating_a_fold_writes_nothing() {
        let files = files(1);
        let mut ws = workspace(&files);
        fold(&mut ws, json!({"folded": false, "all": true})).expect("already open");
        assert!(!files.folds.path().exists());
        fold(&mut ws, json!({"folded": true, "all": true})).expect("fold");
        let mut body = std::fs::read_to_string(files.folds.path()).expect("read");
        body.push_str("# kept\n");
        std::fs::write(files.folds.path(), &body).expect("comment");
        fold(&mut ws, json!({"folded": true, "all": true})).expect("again");
        assert_eq!(
            std::fs::read_to_string(files.folds.path()).expect("read"),
            body
        );
    }

    /// Spec "Unknown group is refused".
    #[test]
    fn an_unknown_group_is_named_and_nothing_changes() {
        let files = files(1);
        let mut ws = workspace(&files);
        let error = fold(
            &mut ws,
            json!({"folded": true, "group_ids": ["g-0", "g-gone"]}),
        )
        .expect_err("unknown");
        assert!(format!("{error:?}").contains("g-gone"), "{error:?}");
        assert_eq!(shown(&ws).0, set(&[]));
        assert!(!files.folds.path().exists());
        for wrong in [
            json!({"folded": true}),
            json!({"folded": true, "all": true, "group_ids": ["g-0"]}),
            json!({"group_ids": ["g-0"]}),
        ] {
            assert!(fold(&mut ws, wrong).is_err());
        }
    }

    #[test]
    fn more_ids_than_groups_can_exist_are_refused() {
        let files = files(1);
        let mut ws = workspace(&files);
        let ids = vec!["g-0"; quickthorn_core::MAX_FAVORITE_GROUPS + 1];
        let error = fold(&mut ws, json!({"folded": true, "group_ids": ids})).expect_err("limit");
        assert!(format!("{error:?}").contains("group_ids"), "{error:?}");
        assert_eq!(shown(&ws).0, set(&[]));
    }

    /// Spec "Two processes fold different groups", through two workspaces.
    #[test]
    fn two_sessions_folding_different_groups_keep_both() {
        let files = files(3);
        let (mut one, mut two) = (workspace(&files), workspace(&files));
        fold(&mut one, json!({"folded": true, "group_ids": ["g-0"]})).expect("one");
        fold(&mut two, json!({"folded": true, "group_ids": ["g-2"]})).expect("two");
        assert_eq!(shown(&workspace(&files)).0, set(&["g-0", "g-2"]));
        execute(&mut one, "hotlist.refresh", Value::Null).expect("refresh");
        assert_eq!(shown(&one).0, set(&["g-0", "g-2"]));
    }

    #[test]
    fn a_fold_that_cannot_be_saved_lasts_for_the_session_and_says_so() {
        let files = files(2);
        std::fs::write(files.folds.path(), "version = 9\n").expect("newer");
        let mut ws = workspace(&files);
        assert!(shown(&ws).1.expect("diagnostic").contains("newer"));
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-0"]})).expect("session fold");
        let (folded, diagnostic) = shown(&ws);
        assert_eq!(folded, set(&["g-0"]));
        assert!(diagnostic.expect("diagnostic").contains("newer"));
        // Refreshing favorites does not undo it.
        execute(&mut ws, "hotlist.refresh", Value::Null).expect("refresh");
        assert_eq!(shown(&ws).0, set(&["g-0"]));

        // A folder where the file belongs makes every read and write fail.
        std::fs::remove_file(files.folds.path()).expect("remove");
        std::fs::create_dir(files.folds.path()).expect("in the way");
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-1"]})).expect("session fold");
        assert_eq!(shown(&ws).0, set(&["g-0", "g-1"]));
        assert!(shown(&ws).1.is_some());
    }

    /// A window with an older group list must not drop another window's fold.
    #[test]
    fn a_stale_window_keeps_folds_of_groups_it_has_not_seen() {
        let old = files(1);
        let mut stale = workspace(&old);
        let more = files(2);
        let grown = std::fs::read(more.favorites.path()).expect("grown");
        std::fs::write(old.favorites.path(), grown).expect("another window saved a group");
        fold(
            &mut workspace(&old),
            json!({"folded": true, "group_ids": ["g-1"]}),
        )
        .expect("fold");
        fold(&mut stale, json!({"folded": true, "group_ids": ["g-0"]})).expect("fold");
        assert_eq!(shown(&workspace(&old)).0, set(&["g-0", "g-1"]));
    }

    /// Damaged favorites: folding still works and forgets nothing.
    #[test]
    fn unreadable_favorites_do_not_prune_folds() {
        let files = files(2);
        let mut ws = workspace(&files);
        // Another window folded a group this one has not seen.
        files
            .folds
            .update(&change(&["g-1", "g-unseen"], true), |_| None)
            .expect("fold");
        std::fs::write(files.favorites.path(), "broken [").expect("damage");
        execute(&mut ws, "hotlist.refresh", Value::Null).expect_err("damaged");
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-0"]})).expect("fold");
        assert_eq!(files.folds.load().folded, set(&["g-0", "g-1", "g-unseen"]));
    }

    /// Group 2 review: the damage was found, and forgotten, before the write.
    #[test]
    fn folding_over_a_damaged_file_sets_it_aside_and_says_so() {
        let files = files(1);
        let mut ws = workspace(&files);
        std::fs::write(files.folds.path(), "not toml [").expect("damaged");
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-0"]})).expect("fold");
        let (folded, diagnostic) = shown(&ws);
        assert_eq!(folded, set(&["g-0"]));
        assert!(diagnostic.expect("diagnostic").contains("set aside"));
        assert!(files.folds.corrupt_path().exists());
    }

    /// Group 2 review: which groups exist is read under the fold lock, after
    /// everything already folded was read.
    #[test]
    fn existing_groups_are_read_while_the_folds_are_locked() {
        let files = files(1);
        let lock = files
            .folds
            .path()
            .with_file_name("my.favorites-view.toml.lock");
        let mut held = false;
        files
            .folds
            .update(&change(&["g-0"], true), |merged| {
                assert_eq!(merged, &set(&["g-0"]));
                let other = std::fs::File::open(&lock).expect("lock file");
                held = other.try_lock().is_err();
                None
            })
            .expect("fold");
        assert!(held);
    }

    /// Group 2 review: a fold that failed to save outlives its group only in
    /// memory.
    #[test]
    fn an_unsaved_fold_of_a_removed_group_is_never_written() {
        let files = files(2);
        std::fs::write(files.folds.path(), "version = 9\n").expect("newer");
        let mut ws = workspace(&files);
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-1"]})).expect("session fold");
        let fewer = self::files(1);
        let body = std::fs::read_to_string(fewer.favorites.path()).expect("read");
        std::fs::write(
            files.favorites.path(),
            body.replace("revision = 1", "revision = 2"),
        )
        .expect("group removed");
        execute(&mut ws, "hotlist.refresh", Value::Null).expect("refresh");
        std::fs::remove_file(files.folds.path()).expect("writable again");
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-0"]})).expect("fold");
        assert_eq!(files.folds.load().folded, set(&["g-0"]));
    }

    fn prepare(ws: &mut Workspace, group: &str) -> quickthorn_core::FavoriteWrite {
        ws.prepare_favorite_command(
            &build_registry().expect("registry"),
            "hotlist.fold_groups",
            &json!({"folded": true, "group_ids": [group]}),
        )
        .expect("prepare")
        .expect("a favorite write")
    }

    /// Group 2 review: desktop writes without holding the workspace, so replies
    /// can arrive in another order than the writes happened.
    #[test]
    fn a_late_reply_does_not_undo_a_later_fold() {
        let files = files(2);
        let mut ws = workspace(&files);
        let (first, second) = (prepare(&mut ws, "g-0"), prepare(&mut ws, "g-1"));
        let (first, second) = (first.perform(), second.perform());
        ws.finish_favorite_write(second).expect("second");
        ws.finish_favorite_write(first).expect("first");
        assert_eq!(shown(&ws).0, set(&["g-0", "g-1"]));
    }

    #[test]
    fn overlapping_folds_that_fail_are_all_kept_for_the_session() {
        let files = files(2);
        std::fs::write(files.folds.path(), "version = 9\n").expect("newer");
        let mut ws = workspace(&files);
        let (first, second) = (prepare(&mut ws, "g-0"), prepare(&mut ws, "g-1"));
        ws.finish_favorite_write(first.perform()).expect("first");
        ws.finish_favorite_write(second.perform()).expect("second");
        execute(&mut ws, "hotlist.refresh", Value::Null).expect("refresh");
        assert_eq!(shown(&ws).0, set(&["g-0", "g-1"]));
        // Once the file can be written, the next fold saves both.
        std::fs::remove_file(files.folds.path()).expect("writable again");
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-0"]})).expect("fold");
        assert_eq!(files.folds.load().folded, set(&["g-0", "g-1"]));
        assert_eq!(shown(&ws).1, None);
    }

    #[test]
    fn a_removed_group_leaves_the_file_on_the_next_fold() {
        let files = files(2);
        files
            .folds
            .update(&change(&["g-gone"], true), |_| None)
            .expect("left over");
        let mut ws = workspace(&files);
        fold(&mut ws, json!({"folded": true, "group_ids": ["g-0"]})).expect("fold");
        assert_eq!(files.folds.load().folded, set(&["g-0"]));
    }
}
