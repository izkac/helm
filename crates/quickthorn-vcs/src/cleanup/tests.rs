#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{cleanup_state, AtomicBool, CleanupState, Path};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("quickthorn-git-probe-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("Could not create fixture: {error}"),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(tree: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(tree)
        .args([
            "-c",
            "user.name=Quickthorn test",
            "-c",
            "user.email=quickthorn@example.test",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/disabled-hooks",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .output()
        .unwrap()
}

fn run(tree: &Path, args: &[&str]) {
    let result = git(tree, args);
    assert!(result.status.success(), "{args:?} {result:?}");
}

fn probe(tree: &Path) -> CleanupState {
    cleanup_state(tree, &AtomicBool::new(false)).unwrap()
}

fn pushed_repository() -> (Fixture, PathBuf) {
    let fixture = Fixture::new();
    let tree = fixture.path().join("tree");
    let remote = fixture.path().join("remote.git");
    fs::create_dir(&tree).unwrap();
    run(
        fixture.path(),
        &["init", "--bare", remote.to_str().unwrap()],
    );
    run(&tree, &["init", "-b", "main"]);
    fs::write(tree.join("data.txt"), b"base").unwrap();
    run(&tree, &["add", "data.txt"]);
    run(&tree, &["commit", "-m", "Base"]);
    run(
        &tree,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    run(&tree, &["push", "-u", "origin", "main"]);
    (fixture, tree)
}

#[test]
fn cleanup_git_accepts_a_fully_pushed_repository() {
    let (_fixture, tree) = pushed_repository();
    let state = probe(&tree);
    assert!(!state.dirty && !state.unpushed && !state.unreachable_head);
}

#[test]
fn cleanup_git_detects_an_unpushed_commit_on_another_branch() {
    let (_fixture, tree) = pushed_repository();
    run(&tree, &["switch", "-c", "side"]);
    run(&tree, &["commit", "--allow-empty", "-m", "Side"]);
    run(&tree, &["switch", "main"]);
    let state = probe(&tree);
    assert!(!state.dirty && state.unpushed);
    run(&tree, &["push", "origin", "side"]);
    assert!(!probe(&tree).unpushed);
}

#[test]
fn cleanup_git_detects_a_stash_with_the_branch_fully_pushed() {
    let (_fixture, tree) = pushed_repository();
    fs::write(tree.join("data.txt"), b"saved changes").unwrap();
    run(&tree, &["stash", "push", "-m", "Fixture saved changes"]);
    let state = probe(&tree);
    assert!(!state.dirty && state.unpushed);
}

#[test]
fn cleanup_git_detects_an_unpushed_commit_reachable_only_from_a_tag() {
    let (_fixture, tree) = pushed_repository();
    run(&tree, &["commit", "--allow-empty", "-m", "Tag only"]);
    run(&tree, &["tag", "keep"]);
    run(&tree, &["update-ref", "refs/heads/main", "HEAD~1"]);
    let state = probe(&tree);
    assert!(!state.dirty && state.unpushed);
}

#[test]
fn cleanup_git_checks_unborn_head_and_detached_commit_reachability() {
    let tree = Fixture::new();
    let tree = tree.path();
    run(tree, &["init", "-b", "main"]);
    let empty = probe(tree);
    assert!(!empty.dirty && !empty.unmerged && !empty.unpushed && !empty.unreachable_head);

    fs::write(tree.join("data.txt"), b"untracked").unwrap();
    assert!(probe(tree).dirty);
    run(tree, &["add", "data.txt"]);
    run(tree, &["commit", "-m", "first"]);
    let index = fs::read(tree.join(".git/index")).unwrap();
    let local = probe(tree);
    assert!(!local.dirty && local.unpushed);
    assert_eq!(fs::read(tree.join(".git/index")).unwrap(), index);
    fs::write(tree.join("data.txt"), b"tracked change").unwrap();
    assert!(probe(tree).dirty);
    fs::write(tree.join("data.txt"), b"untracked").unwrap();

    run(tree, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    run(tree, &["switch", "--detach"]);
    let reachable = probe(tree);
    assert!(!reachable.unpushed && !reachable.unreachable_head);
    run(tree, &["commit", "--allow-empty", "-m", "detached work"]);
    let unreachable = probe(tree);
    assert!(unreachable.unpushed && unreachable.unreachable_head);
    run(tree, &["tag", "keep-detached"]);
    assert!(!probe(tree).unreachable_head);
}

#[test]
fn cleanup_git_reports_conflicts_and_registered_worktrees() {
    let fixture = Fixture::new();
    let tree = fixture.path().join("candidate");
    let linked = fixture.path().join("linked worktree");
    fs::create_dir(&tree).unwrap();
    run(&tree, &["init", "-b", "main"]);
    fs::write(tree.join("conflict"), b"base\n").unwrap();
    run(&tree, &["add", "conflict"]);
    run(&tree, &["commit", "-m", "base"]);
    run(
        &tree,
        &["worktree", "add", "-b", "other", linked.to_str().unwrap()],
    );
    fs::write(linked.join("conflict"), b"other\n").unwrap();
    run(&linked, &["commit", "-am", "other"]);
    assert!(probe(&linked).unpushed);
    fs::write(tree.join("conflict"), b"main\n").unwrap();
    run(&tree, &["commit", "-am", "main"]);
    assert!(!git(&tree, &["merge", "other"]).status.success());

    let state = probe(&tree);
    assert!(state.dirty && state.unmerged);
    assert!(state
        .worktrees
        .iter()
        .any(|path| path.canonicalize().unwrap() == linked.canonicalize().unwrap()));
}

#[test]
fn cleanup_git_refuses_a_tracked_files_external_filter() {
    let fixture = Fixture::new();
    let tree = fixture.path();
    run(tree, &["init", "-b", "main"]);
    fs::write(tree.join("data.txt"), b"content").unwrap();
    run(tree, &["add", "data.txt"]);
    fs::write(
        tree.join(".gitattributes"),
        b"data.txt filter=quickthorn-test\n",
    )
    .unwrap();
    run(
        tree,
        &[
            "config",
            "filter.quickthorn-test.clean",
            "quickthorn-test-filter",
        ],
    );

    let error = cleanup_state(tree, &AtomicBool::new(false)).unwrap_err();
    assert!(error.to_string().contains("uses a Git filter"), "{error}");
}
