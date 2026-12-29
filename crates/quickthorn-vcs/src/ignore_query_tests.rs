use std::io::{self, BufReader, Cursor};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crate::git_test_repo::Repo;
use crate::ignore_query::{await_batch, await_batch_with_clock, exchange_batch};
use crate::IgnoreQuery;

#[test]
fn fake_git_batch_distinguishes_nested_rules_negation_and_tracked_files() {
    let paths = ["nested/drop.log", "nested/keep.log", "nested/tracked.log"];
    let fixture = b"nested/.gitignore\x001\0*.log\0./nested/drop.log\0\
                    nested/.gitignore\x002\0!keep.log\0./nested/keep.log\0\
                    \0\0\0./nested/tracked.log\0";
    let input: Vec<_> = paths
        .iter()
        .map(|name| format!("./{name}").into_bytes())
        .collect();
    let mut sent = Vec::new();
    let mut stdout = BufReader::new(Cursor::new(fixture));
    let progress = AtomicU64::new(0);
    assert_eq!(
        exchange_batch(&mut sent, &mut stdout, &input, &progress).unwrap(),
        [true, false, false]
    );
    assert_eq!(progress.load(Ordering::Acquire), 3);
    assert_eq!(
        sent,
        b"./nested/drop.log\0./nested/keep.log\0./nested/tracked.log\0"
    );
}

#[test]
fn cancelled_wait_does_not_need_a_reply_from_git() {
    let (_unanswered, pending_reply) = std::sync::mpsc::sync_channel::<io::Result<Vec<bool>>>(1);
    let progress = AtomicU64::new(0);
    assert_eq!(
        await_batch(pending_reply, &progress, &AtomicBool::new(true))
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
}

#[test]
fn steady_git_replies_past_30_seconds_succeed_while_stalled_reply_times_out() {
    let cancel = AtomicBool::new(false);
    let idle_timeout = Duration::from_secs(30);

    // 1. Total elapsed time crosses 30s (12s * 4 = 48s), but each poll sees
    // a new reply before the 30s idle deadline, so the batch succeeds.
    let (send, recv) = std::sync::mpsc::sync_channel::<io::Result<Vec<bool>>>(1);
    let progress = AtomicU64::new(0);
    let mut tick = 0u64;
    let mut elapsed = Duration::ZERO;
    let decisions = await_batch_with_clock(recv, &progress, &cancel, idle_timeout, || {
        let current = elapsed;
        tick += 1;
        if tick > 1 {
            elapsed += Duration::from_secs(12);
            progress.fetch_add(1, Ordering::Release);
            if tick == 5 {
                let _ = send.send(Ok(vec![true, false, true]));
            }
        }
        current
    })
    .expect("steady replies past 30s total must not time out");
    assert_eq!(decisions, [true, false, true]);
    assert!(elapsed >= Duration::from_secs(36));

    // 2. Once Git stops replying, crossing 30s without progress times out.
    let (_stalled_sender, stalled_recv) = std::sync::mpsc::sync_channel::<io::Result<Vec<bool>>>(1);
    let stalled_progress = AtomicU64::new(1);
    let mut stalled_elapsed = Duration::ZERO;
    let err = await_batch_with_clock(
        stalled_recv,
        &stalled_progress,
        &cancel,
        idle_timeout,
        || {
            let current = stalled_elapsed;
            stalled_elapsed += Duration::from_secs(12);
            current
        },
    )
    .expect_err("stalled reply must time out after idle deadline");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(stalled_elapsed >= Duration::from_secs(36));
}

#[test]
fn real_git_serves_multiple_batches_and_cancels_the_session() {
    let Some(repo) = Repo::new() else { return };
    let root = &repo.root;
    std::fs::create_dir(root.join("nested")).unwrap();
    std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
    std::fs::create_dir(root.join("target")).unwrap();
    std::fs::write(root.join("nested/.gitignore"), "*.log\n!keep.log\n").unwrap();
    std::fs::write(root.join("nested/tracked.log"), "tracked").unwrap();
    repo.git(&["add", "-f", "nested/tracked.log"]);
    std::fs::write(root.join(".git/info/exclude"), "info.tmp\n").unwrap();
    std::fs::write(root.join("global-rules"), "global.tmp\n").unwrap();
    repo.git(&["config", "core.excludesFile", "global-rules"]);

    let mut query = IgnoreQuery::open(root).unwrap();
    let first = ["target", "nested", "info.tmp", "global.tmp"].map(Path::new);
    assert_eq!(
        query.check(&first, &repo.cancel).unwrap(),
        [true, false, true, true]
    );
    let second = ["nested/drop.log", "nested/keep.log", "nested/tracked.log"].map(Path::new);
    assert_eq!(
        query.check(&second, &repo.cancel).unwrap(),
        [true, false, false]
    );

    let large: Vec<_> = (0..4096)
        .map(|i| format!("nested/long-name-{i:04}.log"))
        .collect();
    let paths: Vec<_> = large.iter().map(Path::new).collect();
    assert_eq!(
        query.check(&paths, &repo.cancel).unwrap(),
        vec![true; paths.len()]
    );
    repo.cancel.store(true, Ordering::Release);
    assert_eq!(
        query.check(&second, &repo.cancel).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert!(query.check(&second, &AtomicBool::new(false)).is_err());
}
