//! Public blocking, termination, and overflow contracts for watch streams.

#![allow(clippy::expect_used)]

use std::thread;
use std::time::Duration;

use quickthorn_vfs::{TryRecvResult, VPath, WatchEvent, WatchEventKind, WatchStream};

fn created(path: &str) -> WatchEvent {
    WatchEvent {
        path: VPath::parse(path).expect("valid path"),
        kind: WatchEventKind::Created,
    }
}

#[test]
fn blocking_receive_waits_for_work_then_drains_before_termination() {
    let (stream, sender, guard) = WatchStream::channel_with_capacity(2);
    let producer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        sender.send(Ok(created("/first")));
        sender.send(Ok(created("/second")));
        drop(guard);
    });

    assert_eq!(
        stream.recv().expect("first").expect("event"),
        created("/first")
    );
    assert_eq!(
        stream.recv().expect("second").expect("event"),
        created("/second")
    );
    assert!(stream.recv().is_none());
    producer.join().expect("producer");
}

#[test]
fn overflow_collapses_stale_backlog_to_one_rescan_and_recovers() {
    let (stream, sender, guard) = WatchStream::channel_with_capacity(1);
    sender.send(Ok(created("/stale")));
    sender.send(Ok(created("/lost")));
    assert!(matches!(
        stream.try_recv(),
        TryRecvResult::Event(Ok(WatchEvent {
            kind: WatchEventKind::Rescan,
            ..
        }))
    ));
    assert!(matches!(stream.try_recv(), TryRecvResult::Empty));

    sender.send(Ok(created("/fresh")));
    assert_eq!(
        stream.recv().expect("fresh").expect("event"),
        created("/fresh")
    );
    drop(guard);
    assert!(stream.recv().is_none());
}

#[test]
fn blocking_overflow_rescans_and_sending_after_stream_drop_is_safe() {
    let (stream, sender, guard) = WatchStream::channel_with_capacity(1);
    sender.send(Ok(created("/stale")));
    sender.send(Ok(created("/lost")));
    assert!(matches!(
        stream.recv(),
        Some(Ok(WatchEvent {
            kind: WatchEventKind::Rescan,
            ..
        }))
    ));
    drop(stream);
    sender.send(Ok(created("/unobserved")));
    drop(guard);
}
