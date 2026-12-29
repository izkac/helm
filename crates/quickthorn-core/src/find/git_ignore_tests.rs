use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_api::FindCriteriaProblem;
use quickthorn_platform::name_index::BackendId;
use quickthorn_testkit::{FakeNameIndex, FakeVfs};
use serde_json::json;

use super::git_ignore::{GitIgnoreBackend, GitIgnoreSession};
use super::roots_tests::{CountingVfs, Wire};
use crate::{CoreError, Settings, SettingsStore};

struct FakeGit {
    installed: bool,
    worktree: Option<PathBuf>,
    opens: AtomicUsize,
}

impl GitIgnoreBackend for FakeGit {
    fn installed(&self) -> bool {
        self.installed
    }

    fn discover(&self, directory: &Path, _: &AtomicBool) -> io::Result<Option<PathBuf>> {
        Ok(self
            .worktree
            .clone()
            .filter(|root| directory.starts_with(root)))
    }

    fn open(&self, root: &Path) -> io::Result<Box<dyn GitIgnoreSession>> {
        assert_eq!(Some(root), self.worktree.as_deref());
        self.opens.fetch_add(1, Ordering::Relaxed);
        Ok(Box::new(FakeSession))
    }
}

struct FakeSession;

const IGNORED: [&str; 3] = ["target", "drop.log", "nested/drop.log"];

impl GitIgnoreSession for FakeSession {
    fn check(&mut self, paths: &[&Path], _: &AtomicBool) -> io::Result<Vec<bool>> {
        Ok(paths
            .iter()
            .map(|path| IGNORED.iter().any(|ignored| *path == Path::new(ignored)))
            .collect())
    }
}

fn files() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/nested")
        .dir("/target")
        .file("/target/inside.log", 1)
        .file("/drop.log", 1)
        .file("/keep.log", 1)
        .file("/tracked.log", 1)
        .file("/nested/drop.log", 1)
        .file("/nested/keep.log", 1)
        .build()
}

fn workspace(tree: FakeVfs, settings_path: &Path, enabled: bool) -> (Wire, Arc<CountingVfs>) {
    let vfs = CountingVfs::new(tree);
    let mut wire = Wire::new(vec![("/", vfs.clone())], "/", "/");
    let store = SettingsStore::at(settings_path.join("settings.toml"));
    let mut settings = Settings::default();
    settings.vcs.git = enabled;
    store.save(&settings).unwrap();
    wire.ws.set_settings_store(store);
    vfs.reset();
    (wire, vfs)
}

#[test]
fn prunes_before_listing_and_reuses_one_worktree_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("nested")).unwrap();
    std::fs::create_dir(root.join("target")).unwrap();
    let git = Arc::new(FakeGit {
        installed: true,
        worktree: Some(root.clone()),
        opens: AtomicUsize::new(0),
    });
    let tree = files().with_native_root(root.clone());
    let index =
        Arc::new(FakeNameIndex::from_fake_vfs(&tree, &root, BackendId::Everything).unwrap());
    let (mut wire, vfs) = workspace(tree, temp.path(), true);
    wire.ws.set_name_index(index.clone());
    let args = json!({
        "scope": "custom", "roots": [{"path": "/"}, {"path": "/nested"}],
        "name": "*.log", "skip_git_ignored": true, "index": "auto"
    });
    wire.ws
        .start_find_with_git(serde_json::from_value(args).unwrap(), git.clone())
        .unwrap();
    wire.wait();
    let mut hits = wire.hits();
    hits.sort();
    assert_eq!(hits, ["/keep.log", "/nested/keep.log", "/tracked.log"]);
    assert_eq!(vfs.listings().get("/nested"), Some(&1));
    assert!(!vfs.listings().contains_key("/target"));
    assert_eq!(git.opens.load(Ordering::Relaxed), 1);
    assert_eq!(index.calls().probe, 0);
    let status = wire.status();
    assert_eq!(status["coverage"]["skipped_git_ignored"], IGNORED.len());
    assert_eq!(status["coverage"]["excluded_folders"], 0);
    assert_eq!(status["coverage"]["excluded_files"], 0);
    assert_eq!(status["coverage"]["complete"], true);
    assert_eq!(status["coverage"]["roots"][0]["git_ignore"], "applied");
    assert_eq!(status["coverage"]["roots"][0]["source"]["kind"], "walk");
    assert_eq!(status["query"]["skip_git_ignored"], true);
}

#[test]
fn saved_draft_round_trips_the_explicit_criterion() {
    let args: crate::command::FindStartArgs = serde_json::from_value(json!({
        "name": "*.log", "skip_git_ignored": true
    }))
    .unwrap();
    let draft = args.saved_criteria().unwrap().draft();
    let reopened: crate::command::FindStartArgs =
        serde_json::from_value(serde_json::to_value(draft).unwrap()).unwrap();
    assert!(reopened.criteria().unwrap().skip_git_ignored);
}

#[test]
fn identifies_nonlocal_and_non_worktree_roots_without_pruning() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for (tree, reason) in [
        (files(), "non_local"),
        (files().with_native_root(root), "outside_worktree"),
    ] {
        let git = Arc::new(FakeGit {
            installed: true,
            worktree: None,
            opens: AtomicUsize::new(0),
        });
        let (mut wire, vfs) = workspace(tree, temp.path(), true);
        let args = json!({"name": "*.log", "skip_git_ignored": true});
        wire.ws
            .start_find_with_git(serde_json::from_value(args).unwrap(), git.clone())
            .unwrap();
        wire.wait();
        assert!(wire.hits().iter().any(|path| path == "/target/inside.log"));
        assert_eq!(vfs.listings().get("/target"), Some(&1));
        assert_eq!(wire.status()["coverage"]["roots"][0]["git_ignore"], reason);
        assert_eq!(git.opens.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn rejects_the_criterion_when_git_is_disabled_or_missing() {
    let temp = tempfile::tempdir().unwrap();
    for (enabled, installed, expected) in [
        (false, true, FindCriteriaProblem::GitDisabled),
        (true, false, FindCriteriaProblem::GitNotInstalled),
    ] {
        let (mut wire, _) = workspace(files(), temp.path(), enabled);
        wire.start(json!({"name": "*.log"}));
        wire.wait();
        let before = wire.hits();
        assert!(before.iter().any(|path| path == "/target/inside.log"));
        let git = Arc::new(FakeGit {
            installed,
            worktree: None,
            opens: AtomicUsize::new(0),
        });
        let args = json!({"name": "*.log", "skip_git_ignored": true});
        let error = wire
            .ws
            .start_find_with_git(serde_json::from_value(args).unwrap(), git)
            .unwrap_err();
        assert!(
            matches!(error, CoreError::InvalidFindCriteria { field, problem, .. }
            if field == "skip_git_ignored" && problem == expected)
        );
        assert_eq!(wire.hits(), before);
    }
}
