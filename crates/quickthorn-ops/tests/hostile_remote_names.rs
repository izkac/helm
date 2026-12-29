//! F55: a folder copied from a server carries whatever names that server
//! lists. One that is really a path must fail as an item, not be written
//! wherever it points.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use std::sync::Arc;

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath};

#[test]
fn f55_a_copied_remote_folder_cannot_write_outside_its_destination() {
    let outer = tempfile::tempdir().expect("temporary directory");
    let root = outer.path().join("root");
    std::fs::create_dir_all(root.join("out")).expect("destination");
    let escape = outer.path().join("escaped.txt");

    let remote = FakeVfs::builder()
        .dir("/photos")
        .file_with_content("/photos/a.txt", b"a".to_vec())
        .file_named("/photos", escape.clone().into_os_string(), 7)
        .file_with_content("/photos/z.txt", b"z".to_vec())
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::parse("/remote").unwrap(), Arc::new(remote));
    mounts.mount(
        VPath::parse("/local").unwrap(),
        Arc::new(LocalProvider::new(root.clone())),
    );
    let engine = Engine::new(MountedProvider::new(mounts).as_provider(), |_| {});

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![VPath::parse("/remote/photos").unwrap()],
                destination: VPath::parse("/local/out").unwrap(),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("the folder itself is an ordinary copy");
    let state = engine.wait(job);

    assert!(!escape.exists(), "written outside the destination");
    assert_eq!(state, Some(JobState::CompletedWithErrors));
    assert_eq!(engine.failures(job, 0, 10).unwrap().failures.len(), 1);
    let copied = root.join("out").join("photos");
    assert_eq!(std::fs::read(copied.join("a.txt")).unwrap(), b"a");
    assert_eq!(std::fs::read(copied.join("z.txt")).unwrap(), b"z");
}
