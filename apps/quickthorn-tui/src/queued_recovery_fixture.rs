//! Real native work paused before worker admission, then reopened by the caller.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{JobId, JobState};
use quickthorn_ops::{Engine, JobRequest, JobSpec, Journal, ProviderIdentity};
use quickthorn_vfs::{MountedProvider, VPath, VfsProvider};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// The producer and its submission threads are gone before this returns.
pub(super) fn paused_copy_jobs(
    queue: &Path,
    sources: &[PathBuf],
    destination: &Path,
) -> Vec<JobId> {
    std::fs::create_dir_all(queue).expect("queue directory");
    let provider = Arc::new(MountedProvider::platform_local());
    let identity = provider.stable_undo_identity();
    let (arrived, arrivals) = mpsc::channel();
    let (release, releases) = mpsc::channel();
    let releases = Mutex::new(releases);
    let sink = move |event: quickthorn_ops::JobEvent| {
        if event.generation == 1 {
            arrived.send(event.job).expect("submission event");
            releases
                .lock()
                .expect("gate lock")
                .recv_timeout(Duration::from_secs(30))
                .expect("release submission gate");
        }
    };
    let journal = Journal::open(queue.join("queue.jsonl")).expect("native journal");
    let engine = Arc::new(
        match identity {
            Some(identity) => Engine::open_with_provider_identity(
                provider,
                ProviderIdentity::new(identity),
                journal,
                sink,
            ),
            None => Engine::open(provider, journal, sink),
        }
        .expect("native engine"),
    );
    let destination =
        VPath::from_os_path(&std::fs::canonicalize(destination).expect("destination directory"))
            .expect("logical destination");
    let mut jobs = Vec::new();
    for source in sources {
        let source = VPath::from_os_path(&std::fs::canonicalize(source).expect("native source"))
            .expect("logical source");
        let destination = destination.clone();
        let submitter = engine.clone();
        let thread = std::thread::spawn(move || {
            submitter.submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![source],
                    destination,
                },
                quickthorn_api::ConflictPolicy::Ask,
            ))
        });
        let id = arrivals
            .recv_timeout(Duration::from_secs(30))
            .expect("initial submission event");
        engine.pause(id).expect("pause before worker admission");
        release.send(()).expect("admit paused worker");
        assert_eq!(
            thread
                .join()
                .expect("submission thread")
                .expect("submission"),
            id
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let info = engine.job(id).expect("submitted job");
            if info.state == JobState::Paused {
                assert!(info.parked_on.is_none());
                assert!(info.parked_failure.is_none());
                assert_eq!(info.progress.items_done, 0);
                break;
            }
            assert!(Instant::now() < deadline, "paused worker: {info:?}");
            std::thread::yield_now();
        }
        jobs.push(id);
    }
    drop(engine);
    jobs
}
