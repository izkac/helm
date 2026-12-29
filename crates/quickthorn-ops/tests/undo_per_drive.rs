//! One drive never decides whether undo works on another: a drive without an
//! identity of its own, such as a FAT stick, turned undo off everywhere.

#![cfg(any(target_os = "linux", windows))]
#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use quickthorn_ops::{
    ConflictPolicy, Engine, EngineUndoStatus, JobRequest, JobSpec, JobState, Journal,
    ProviderIdentity,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath, VfsProvider};
use tempfile::TempDir;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn local(folder: &TempDir) -> Arc<LocalProvider> {
    Arc::new(LocalProvider::new(folder.path().to_path_buf()))
}

/// Claims undo like every local drive, but cannot say which drive it is.
fn stick() -> Arc<FakeVfs> {
    let stick = Arc::new(FakeVfs::builder().build());
    assert!(stick.capabilities().strong_mutation_proof);
    assert_eq!(stick.stable_undo_identity(), None);
    stick
}

fn drives(folder: &TempDir) -> MountedProvider {
    let mut table = MountTable::new();
    table.mount(path("/C"), local(folder));
    MountedProvider::new(table)
}

fn open(mounted: &MountedProvider, identity: ProviderIdentity, queue: &Path) -> Engine {
    Engine::open_with_provider_identity(
        mounted.as_provider(),
        identity,
        Journal::open(queue.join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine")
}

fn live(mounted: &MountedProvider) -> ProviderIdentity {
    ProviderIdentity::of(&*mounted.as_provider()).expect("identity")
}

fn create(engine: &Engine, file: &str) {
    let job = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile { path: path(file) },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
}

fn undo(engine: &Engine) {
    let job = engine.submit_undo().expect("undo");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
}

fn refusal(engine: &Engine) -> String {
    assert!(engine.submit_undo().is_err());
    match engine.undo_status() {
        EngineUndoStatus::Unavailable(why) => why.reason().to_owned(),
        other => panic!("undo must be refused, got {other:?}"),
    }
}

#[test]
fn a_drive_that_comes_and_goes_leaves_undo_on_the_others_alone() {
    let (c, d, queue) = (TempDir::new(), TempDir::new(), TempDir::new());
    let (c, d, queue) = (c.expect("c"), d.expect("d"), queue.expect("queue"));
    let mounted = drives(&c);
    let engine = open(&mounted, live(&mounted), queue.path());

    create(&engine, "/C/before.txt");
    mounted.mount(path("/E"), stick());
    mounted.mount(path("/D"), local(&d));
    create(&engine, "/C/during.txt");
    undo(&engine);
    undo(&engine);
    assert!(!c.path().join("before.txt").exists());

    create(&engine, "/C/during.txt");
    mounted.unmount(&path("/E"));
    mounted.unmount(&path("/D"));
    undo(&engine);
    assert!(!c.path().join("during.txt").exists());

    // The same with a stick that is there when the program starts.
    create(&engine, "/C/earlier.txt");
    drop(engine);
    mounted.mount(path("/E"), stick());
    let engine = open(&mounted, live(&mounted), queue.path());
    undo(&engine);
    assert!(!c.path().join("earlier.txt").exists());
}

#[test]
fn a_drive_without_an_identity_has_no_undo_of_its_own() {
    let (c, queue) = (TempDir::new().expect("c"), TempDir::new().expect("queue"));
    let mounted = drives(&c);
    let stick = stick();
    mounted.mount(path("/E"), stick.clone());
    let engine = open(&mounted, live(&mounted), queue.path());

    create(&engine, "/E/new.txt");
    assert!(refusal(&engine).contains("undo does not work on this drive"));
    assert!(stick.metadata(&path("/new.txt")).is_ok());
}

#[test]
fn another_drive_in_the_same_place_is_refused_and_the_rest_still_works() {
    let (c, d, other, queue) = (
        TempDir::new(),
        TempDir::new(),
        TempDir::new(),
        TempDir::new(),
    );
    let (c, d) = (c.expect("c"), d.expect("d"));
    let (other, queue) = (other.expect("other"), queue.expect("queue"));
    let mounted = drives(&c);
    mounted.mount(path("/D"), local(&d));
    let engine = open(&mounted, live(&mounted), queue.path());

    create(&engine, "/D/mine.txt");
    mounted.unmount(&path("/D"));
    assert!(refusal(&engine).contains("needs the drive this step was made on"));

    mounted.mount(path("/D"), local(&other));
    std::fs::write(other.path().join("mine.txt"), b"").expect("same name");
    assert!(refusal(&engine).contains("needs the drive this step was made on"));
    assert!(other.path().join("mine.txt").exists());

    create(&engine, "/C/fine.txt");
    undo(&engine);
    assert!(!c.path().join("fine.txt").exists());

    mounted.unmount(&path("/D"));
    mounted.mount(path("/D"), local(&d));
    undo(&engine);
    assert!(!d.path().join("mine.txt").exists());
}

#[test]
fn steps_recorded_for_all_drives_together_still_undo() {
    let (c, d, queue) = (TempDir::new(), TempDir::new(), TempDir::new());
    let (c, d, queue) = (c.expect("c"), d.expect("d"), queue.expect("queue"));
    let mounted = drives(&c);
    let old = ProviderIdentity::new(mounted.stable_undo_identity().expect("identity"));
    let engine = open(&mounted, old, queue.path());
    create(&engine, "/C/one.txt");
    create(&engine, "/C/two.txt");
    drop(engine);

    mounted.mount(path("/E"), stick());
    let engine = open(&mounted, live(&mounted), queue.path());
    undo(&engine);
    assert!(!c.path().join("two.txt").exists());

    // Such a step does not say which of its drives it needs.
    mounted.mount(path("/D"), local(&d));
    assert!(refusal(&engine).contains("needs the drive this step was made on"));
    mounted.unmount(&path("/D"));
    undo(&engine);
    assert!(!c.path().join("one.txt").exists());
}
