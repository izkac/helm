//! Cross-mount Engine copy: Local ↔ SFTP via MountedProvider.
//!
//! Spec (`operation-engine` delta): a copy whose source and destination resolve
//! to different mounts MUST succeed when one mount is local and the other is
//! an `SftpProvider`, going through the ordinary Engine path — not a side
//! channel. Destination bytes must match the source fixture payload.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState, PROGRESS_STEP};
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer};
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// Payload that is neither all-zero nor one repeated byte, so a provider
/// fabricating content of the right length fails the comparison.
fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn read_bytes(vfs: &dyn VfsProvider, path: &str) -> Vec<u8> {
    vfs.read(&vp(path))
        .expect("read must open")
        .read_to_end()
        .expect("read must drain")
}

/// Local TempDir at `/local`, FixtureServer SFTP at `/remote`, shared as one
/// [`MountedProvider`] for Engine submit/wait.
fn cross_mount(
    local_root: &std::path::Path,
    server: &FixtureServer,
) -> Arc<dyn VfsProvider + Send + Sync> {
    let mut table = MountTable::new();
    table.mount(
        vp("/local"),
        Arc::new(LocalProvider::new(local_root.to_path_buf())),
    );
    table.mount(vp("/remote"), Arc::new(server.connect_provider()));
    MountedProvider::new(table).as_provider()
}

#[test]
fn local_to_sftp_copy_settles_with_matching_bytes() {
    let bytes = payload(4_096);
    let local = tempfile::tempdir().expect("local tempdir");
    std::fs::write(local.path().join("payload.bin"), &bytes).expect("seed local");

    let server = FixtureServer::start(&[]);
    let vfs = cross_mount(local.path(), &server);
    let engine = Engine::new(Arc::clone(&vfs), |_| {});

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/local/payload.bin")],
                destination: vp("/remote"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    let state = engine.wait(id).expect("terminal or park");
    assert_eq!(
        state,
        JobState::Completed,
        "Local→SFTP copy must settle cleanly, got {state:?}"
    );
    assert!(
        engine.job(id).expect("job").state.is_clean_success(),
        "job summary must be clean success"
    );
    assert_eq!(
        read_bytes(vfs.as_ref(), "/remote/payload.bin"),
        bytes,
        "destination bytes must match the local source payload"
    );
}

#[test]
fn sftp_to_local_copy_settles_with_matching_bytes() {
    // FixtureNode::File needs `'static` bytes — fixed marker, not generated.
    const MARKER: &[u8] = b"sftp-cross-mount-marker-payload-v1";

    let local = tempfile::tempdir().expect("local tempdir");
    let server = FixtureServer::start(&[("payload.bin", FixtureNode::File(MARKER))]);
    let vfs = cross_mount(local.path(), &server);
    let dated = quickthorn_vfs::SetAttributesRequest {
        mtime: Some(1_000_000_000),
        ..Default::default()
    };
    vfs.set_attributes(&vp("/remote/payload.bin"), &dated)
        .expect("date the file on the server");
    let engine = Engine::new(Arc::clone(&vfs), |_| {});

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/remote/payload.bin")],
                destination: vp("/local"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    let state = engine.wait(id).expect("terminal or park");
    assert_eq!(
        state,
        JobState::Completed,
        "SFTP→Local copy must settle cleanly, got {state:?}"
    );
    assert!(
        engine.job(id).expect("job").state.is_clean_success(),
        "job summary must be clean success"
    );
    assert_eq!(
        read_bytes(vfs.as_ref(), "/local/payload.bin"),
        MARKER,
        "destination bytes must match the SFTP source fixture"
    );
    let copied = vfs.metadata(&vp("/local/payload.bin")).expect("metadata");
    assert_eq!(copied.mtime, dated.mtime, "a download keeps the date (F3)");
}

/// F125: a private file or folder copied from one server to another stays
/// private and a program stays runnable, also when a Windows machine copies.
/// The date travels too.
#[test]
fn a_copy_between_servers_keeps_permissions_and_dates() {
    let from = FixtureServer::start(&[(
        "work",
        FixtureNode::Dir(&[
            ("secret.txt", FixtureNode::File(b"secret")),
            ("tool.sh", FixtureNode::File(b"tool")),
            ("empty", FixtureNode::File(b"")),
        ]),
    )]);
    let to = FixtureServer::start(&[]);
    let mut table = MountTable::new();
    table.mount(vp("/from"), Arc::new(from.connect_provider()));
    table.mount(vp("/to"), Arc::new(to.connect_provider()));
    let vfs = MountedProvider::new(table).as_provider();
    let modes = [
        ("work", 0o700),
        ("work/secret.txt", 0o600),
        ("work/tool.sh", 0o755),
        ("work/empty", 0o440),
    ];
    for (path, mode) in modes {
        let facts = quickthorn_vfs::SetAttributesRequest {
            mtime: Some(1_000_000_000),
            posix_mode: Some(mode),
            ..Default::default()
        };
        vfs.set_attributes(&vp(&format!("/from/{path}")), &facts)
            .expect("set up the source");
    }

    let engine = Engine::new(Arc::clone(&vfs), |_| {});
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/from/work")],
                destination: vp("/to"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    for (path, mode) in modes {
        assert_eq!(to.posix_mode_of(path), Some(mode), "{path}");
    }
    assert_eq!(read_bytes(vfs.as_ref(), "/to/work/secret.txt"), b"secret");
    let copied = vfs.metadata(&vp("/to/work/secret.txt")).expect("metadata");
    assert_eq!(copied.mtime, Some(1_000_000_000));
}

/// F125: the same between a server and this computer, both ways.
#[cfg(unix)]
#[test]
fn downloads_and_uploads_keep_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let local = tempfile::tempdir().expect("local tempdir");
    let server = FixtureServer::start(&[(
        "work",
        FixtureNode::Dir(&[("secret.txt", FixtureNode::File(b"secret"))]),
    )]);
    let vfs = cross_mount(local.path(), &server);
    for (path, mode) in [("/remote/work", 0o750), ("/remote/work/secret.txt", 0o600)] {
        let mode = quickthorn_vfs::SetAttributesRequest {
            posix_mode: Some(mode),
            ..Default::default()
        };
        vfs.set_attributes(&vp(path), &mode).expect("set up");
    }
    let engine = Engine::new(Arc::clone(&vfs), |_| {});
    let copy = |source: &str, destination: &str| {
        let request = JobRequest::Copy {
            sources: vec![vp(source)],
            destination: vp(destination),
        };
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Fail))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    };
    copy("/remote/work", "/local");
    let mode_of = |path: &str| {
        let meta = std::fs::metadata(local.path().join(path)).expect("downloaded");
        meta.permissions().mode() & 0o777
    };
    assert_eq!(mode_of("work"), 0o750);
    assert_eq!(mode_of("work/secret.txt"), 0o600);

    std::fs::rename(local.path().join("work"), local.path().join("back")).expect("rename");
    copy("/local/back", "/remote");
    assert_eq!(server.posix_mode_of("back"), Some(0o750));
    assert_eq!(server.posix_mode_of("back/secret.txt"), Some(0o600));
}

/// Engine Local→SFTP copy survives a fixture disconnect that lands mid-transfer.
///
/// Payload is sized from [`PROGRESS_STEP`] (engine mid-item progress cadence),
/// which is well above the runner's measured `CHUNK` (64 KiB), so the copy is
/// multi-chunk and emits `bytes_done` before the item completes. Disconnect is
/// event-driven: JobEvent wakes a waiter that only kills clients while
/// `0 < bytes_done < total`. Fails closed if that window never appears.
#[test]
fn local_to_sftp_mid_copy_disconnect_settles_with_matching_bytes() {
    // 2× progress step ⇒ at least one mid-item announcement with bytes still
    // remaining (PROGRESS_STEP done, PROGRESS_STEP left). Expected content is
    // the fixture vector itself — never a magic length from the brief.
    let bytes = payload(2 * PROGRESS_STEP as usize);
    let expected_len = bytes.len() as u64;
    let local = tempfile::tempdir().expect("local tempdir");
    std::fs::write(local.path().join("payload.bin"), &bytes).expect("seed local");

    let server = FixtureServer::start(&[]);
    let vfs = cross_mount(local.path(), &server);

    let wake = Arc::new((Mutex::new(()), Condvar::new()));
    let wake_sink = Arc::clone(&wake);
    let engine = Arc::new(Engine::new(Arc::clone(&vfs), move |_event| {
        wake_sink.1.notify_all();
    }));

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/local/payload.bin")],
                destination: vp("/remote"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    let engine_wait = Arc::clone(&engine);
    let waiter = thread::spawn(move || engine_wait.wait(id));

    let disconnected = AtomicBool::new(false);
    let mut mid_bytes: Option<u64> = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    let (lock, cvar) = &*wake;
    let mut guard = lock.lock().expect("wake lock");
    loop {
        let job = engine.job(id).expect("job");
        let done = job.progress.bytes_done;
        if done > 0 && done < expected_len {
            mid_bytes = Some(done);
            server.disconnect_clients();
            disconnected.store(true, Ordering::SeqCst);
            break;
        }
        if job.state.is_terminal() {
            break;
        }
        let now = Instant::now();
        assert!(
            now < deadline,
            "timed out waiting for mid-transfer progress (bytes_done in (0, {expected_len}))"
        );
        let (g, _) = cvar
            .wait_timeout(guard, deadline.saturating_duration_since(now))
            .expect("wake wait");
        guard = g;
    }
    drop(guard);

    let mid_at = mid_bytes.expect(
        "disconnect must land mid-transfer: need 0 < bytes_done < total before the job settles",
    );
    assert!(
        disconnected.load(Ordering::SeqCst),
        "fixture disconnect_clients must have run at mid-transfer (bytes_done={mid_at})"
    );

    let state = waiter
        .join()
        .expect("wait thread")
        .expect("terminal or park");
    assert_eq!(
        state,
        JobState::Completed,
        "Local→SFTP copy must complete after mid-transfer disconnect, got {state:?}"
    );
    assert!(
        engine.job(id).expect("job").state.is_clean_success(),
        "job summary must be clean success after reconnect/resume"
    );
    assert_eq!(
        read_bytes(vfs.as_ref(), "/remote/payload.bin"),
        bytes,
        "destination bytes must match the local source payload after mid-copy disconnect"
    );
}
