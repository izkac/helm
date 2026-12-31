use super::*;
use crate::favorite_health_recorder::tests::GatedRuntime;
use std::fs::OpenOptions;

#[test]
fn initial_publication_after_notifier_registration_wakes_consumer_without_worker_locks() {
    let directory = tempfile::tempdir().expect("fixture");
    let favorites = crate::FavoriteStore::at(directory.path().join("favorites.toml"));
    let runtime = Arc::new(GatedRuntime::new());
    let state = FavoriteStateStore::for_favorites(&favorites).with_runtime(runtime.clone());
    std::fs::write(state.path(), "malformed = [").expect("force initial recovery");
    let state_lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state.lock_path())
        .expect("persistent lock");
    state_lock.lock().expect("hold recovery");
    let writer = FavoriteHealthFlushHandle::spawn(state).expect("worker");
    runtime.wait();
    assert_eq!(
        writer.published_generation(),
        0,
        "initial load is still in flight"
    );
    let queue = Arc::downgrade(&writer.queue);
    let completion = Arc::downgrade(&writer.completion);
    let notifier = Arc::downgrade(&writer.notifier);
    let (send, receive) = mpsc::channel();
    writer
        .set_notifier(Arc::new(move || {
            assert!(queue.upgrade().expect("queue").try_lock().is_ok());
            assert!(notifier.upgrade().expect("notifier").try_lock().is_ok());
            let completion = completion.upgrade().expect("completion");
            assert!(completion
                .try_lock()
                .expect("unlocked publication")
                .as_ref()
                .expect("initial completion")
                .document
                .is_some());
            send.send(()).expect("wake");
        }))
        .expect("register during load");
    state_lock.unlock().expect("unlock recovery");
    runtime.release();
    receive
        .recv_timeout(Duration::from_secs(30))
        .expect("initial publication must wake a registered idle consumer");
    assert!(
        matches!(
            writer.flush(Duration::from_secs(30)),
            Err(FavoriteStateDiagnostic::Invalid { .. })
        ),
        "the forced malformed startup remains a diagnostic, independent of its wake"
    );
}
