//! What the scan does when it meets a symlink, against a real filesystem.
//!
//! `FakeVfs` cannot build one — its fixture builder has no symlink — so this
//! is the only place the behaviour can be pinned at all. That is worth saying
//! plainly rather than leaving as an oddity: the in-memory harness covers the
//! logic, and the semantics that only exist on a disk get tested on a disk.
//!
//! The delete case is the one that matters. Walking *through* a symlinked
//! directory during a delete would plan the removal of files that live
//! somewhere else entirely — the user asked to delete a link and would lose
//! whatever it aimed at. Nothing else in this change can fail that badly.

#![cfg(unix)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::os::unix::fs::symlink;

use quickthorn_ops::{ConflictPolicy, ItemAction, JobRequest, JobSpec, Plan};
use quickthorn_vfs::{LocalProvider, VPath};
use tempfile::TempDir;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// A tree with a real directory, a real file, and links to each — plus an
/// `outside/` directory that nothing may ever plan against.
fn fixture() -> (LocalProvider, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::create_dir(root.join("src")).expect("mkdir src");
    std::fs::write(root.join("src/real.txt"), b"real").expect("write");

    std::fs::create_dir(root.join("outside")).expect("mkdir outside");
    std::fs::write(root.join("outside/secret.txt"), b"not yours").expect("write");
    std::fs::write(root.join("outside/also.txt"), b"nor this").expect("write");

    symlink(root.join("outside"), root.join("src/link-to-dir")).expect("symlink dir");
    symlink(root.join("src/real.txt"), root.join("src/link-to-file")).expect("symlink file");

    std::fs::create_dir(root.join("dst")).expect("mkdir dst");
    (LocalProvider::new(root.to_path_buf()), dir)
}

fn plan_for(provider: &LocalProvider, request: JobRequest) -> Plan {
    quickthorn_ops::scan(provider, &JobSpec::new(request, ConflictPolicy::Fail)).expect("scan")
}

fn targets(plan: &Plan) -> Vec<String> {
    let mut names: Vec<String> = plan
        .items()
        .iter()
        .map(|item| item.target().display())
        .collect();
    names.sort();
    names
}

/// The whole reason recursion is restricted to `FileType::Dir`.
#[test]
fn a_recursive_delete_removes_a_directory_link_without_touching_what_it_points_at() {
    let (provider, _dir) = fixture();
    let plan = plan_for(
        &provider,
        JobRequest::Delete {
            targets: vec![vp("/src")],
            recursive: true,
        },
    );

    assert_eq!(
        targets(&plan),
        vec![
            "/src",
            "/src/link-to-dir",
            "/src/link-to-file",
            "/src/real.txt",
        ],
        "the link itself is removed; nothing beneath what it aims at is planned"
    );
    for item in plan.items() {
        assert!(
            !item.target().display().starts_with("/outside"),
            "the scan planned {} — following a directory link during a delete \
             destroys files the user never named",
            item.target().display()
        );
    }
}

/// A symlink to a directory cannot be reproduced by this VFS, and copying
/// *through* it would silently duplicate a tree that lives elsewhere. Refused,
/// recorded, and the rest of the copy still planned.
#[test]
fn a_copy_refuses_a_directory_link_and_plans_everything_else() {
    let (provider, _dir) = fixture();
    let plan = plan_for(
        &provider,
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
    );

    let recorded: Vec<String> = plan
        .scan_errors()
        .iter()
        .map(|err| err.path.display())
        .collect();
    assert_eq!(
        recorded,
        vec!["/src/link-to-dir"],
        "the refusal is recorded, not silent — a job that copies less than it \
         was asked and reports success is the worse failure"
    );
    assert_eq!(
        targets(&plan),
        vec!["/dst/src", "/dst/src/link-to-file", "/dst/src/real.txt",],
        "everything the scan can reproduce is still planned"
    );
}

/// A link to a *file* is copied through, producing an ordinary file. That is
/// what `cp` does by default and what someone dragging a file expects.
#[test]
fn a_copy_follows_a_file_link_and_plans_it_as_an_ordinary_file() {
    let (provider, _dir) = fixture();
    let plan = plan_for(
        &provider,
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
    );

    let link = plan
        .items()
        .iter()
        .find(|item| item.target().display() == "/dst/src/link-to-file")
        .expect("the file link is planned");
    assert_eq!(link.action(), ItemAction::CopyFile);
    assert_eq!(
        link.source().expect("a copy has a source").display(),
        "/src/link-to-file"
    );
}

/// A move renames the link itself, so there is nothing to follow and nothing
/// to refuse — planned shallowly like every other move.
#[test]
fn a_move_of_a_directory_link_plans_one_item_and_no_error() {
    let (provider, _dir) = fixture();
    let plan = plan_for(
        &provider,
        JobRequest::Move {
            sources: vec![vp("/src/link-to-dir")],
            destination: vp("/dst"),
        },
    );

    assert_eq!(plan.item_count(), 1);
    assert_eq!(plan.items()[0].action(), ItemAction::MoveEntry);
    assert_eq!(plan.items()[0].target().display(), "/dst/link-to-dir");
    assert!(plan.scan_errors().is_empty());
}
