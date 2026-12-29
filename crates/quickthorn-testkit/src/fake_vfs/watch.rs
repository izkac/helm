//! Scripted watch feeds for [`FakeVfs`](super::FakeVfs).

use std::sync::{Arc, Mutex};

use quickthorn_vfs::{
    Result as VfsResult, VfsError, WatchEvent, WatchGuard, WatchSender, WatchStream,
};

use super::util::lock_or_recover;

/// A scripted feed of [`WatchEvent`]s (or errors) for one watched path.
///
/// Obtained via [`FakeVfs::watch_script`](super::FakeVfs::watch_script);
/// every [`quickthorn_vfs::VfsProvider::watch`] call on the same path shares the
/// same script and gets its own [`WatchStream`] fed from it. Semantics:
///
/// - Each `watch()` call replays every previously-`emit`ted item (in order)
///   into its new stream, then keeps delivering future `emit`/`emit_error`
///   calls live — so scripting before or after `watch()` both work.
/// - `close()` terminates every stream — past and future — subscribed to
///   this script; already-enqueued items are still delivered first (they sit
///   in each stream's channel buffer), matching [`WatchGuard`] drop semantics.
/// - Cloneable and `Send`: hand a clone to another thread to drive events
///   from there (e.g. a debounce test feeding a background engine).
#[derive(Clone)]
pub struct WatchScript {
    state: Arc<Mutex<ScriptState>>,
}

#[derive(Default)]
struct ScriptState {
    log: Vec<VfsResult<WatchEvent>>,
    closed: bool,
    subscribers: Vec<(WatchSender, WatchGuard)>,
}

impl std::fmt::Debug for WatchScript {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchScript").finish_non_exhaustive()
    }
}

impl WatchScript {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ScriptState::default())),
        }
    }

    /// Enqueue a successful watch event, delivered (in order) to every
    /// stream already subscribed and to any subscribed later. No-op once
    /// [`Self::close`] has been called.
    pub fn emit(&self, event: WatchEvent) {
        self.push(Ok(event));
    }

    /// Enqueue a provider error, delivered like [`Self::emit`]. No-op once
    /// [`Self::close`] has been called.
    pub fn emit_error(&self, err: VfsError) {
        self.push(Err(err));
    }

    /// Terminate every stream subscribed to this script, now and in the
    /// future. Idempotent; already-enqueued items are still delivered before
    /// termination is observed by each stream.
    pub fn close(&self) {
        let mut state = lock_or_recover(&self.state);
        state.closed = true;
        // Dropping each (sender, guard) pair terminates its stream via the
        // same guard-drop path a real WatchStream consumer would observe.
        state.subscribers.clear();
    }

    fn push(&self, item: VfsResult<WatchEvent>) {
        let mut state = lock_or_recover(&self.state);
        if state.closed {
            return;
        }
        for (sender, _guard) in &state.subscribers {
            sender.send(item.clone());
        }
        state.log.push(item);
    }

    /// Build a fresh [`WatchStream`] fed by this script: past events replay
    /// first, then live events arrive as they're emitted.
    pub(crate) fn subscribe(&self) -> WatchStream {
        let (stream, sender, guard) = WatchStream::channel();
        let mut state = lock_or_recover(&self.state);
        for item in &state.log {
            sender.send(item.clone());
        }
        if !state.closed {
            state.subscribers.push((sender, guard));
        }
        // If already closed, `guard` drops here at end of scope, terminating
        // the stream immediately after the replayed events are delivered.
        stream
    }
}

#[cfg(test)]
mod tests {
    use super::super::FakeVfs;
    use quickthorn_vfs::{VPath, VfsError, VfsProvider, WatchEvent, WatchEventKind};

    fn event(path: &str, kind: WatchEventKind) -> WatchEvent {
        WatchEvent {
            path: VPath::parse(path).expect("valid path"),
            kind,
        }
    }

    #[test]
    fn capabilities_watch_is_true() {
        let vfs = FakeVfs::empty();
        assert!(vfs.capabilities().watch);
    }

    #[test]
    fn scripted_burst_arrives_in_order() {
        let vfs = FakeVfs::empty();
        let path = VPath::parse("/docs").expect("path");
        let script = vfs.watch_script(&path);

        script.emit(event("/docs/a.txt", WatchEventKind::Created));
        script.emit(event("/docs/a.txt", WatchEventKind::Modified));
        script.emit(event("/docs/a.txt", WatchEventKind::Deleted));
        script.emit(event("/docs", WatchEventKind::Rescan));

        let stream = vfs.watch(&path).expect("watch must succeed");
        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/docs/a.txt", WatchEventKind::Created)
        );
        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/docs/a.txt", WatchEventKind::Modified)
        );
        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/docs/a.txt", WatchEventKind::Deleted)
        );
        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/docs", WatchEventKind::Rescan)
        );
    }

    #[test]
    fn emit_before_watch_call_is_delivered_to_returned_stream() {
        let vfs = FakeVfs::empty();
        let path = VPath::parse("/watched").expect("path");
        let script = vfs.watch_script(&path);
        script.emit(event("/watched", WatchEventKind::Created));

        let stream = vfs.watch(&path).expect("watch must succeed");
        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/watched", WatchEventKind::Created)
        );
    }

    #[test]
    fn emit_after_watch_call_is_delivered_to_returned_stream() {
        let vfs = FakeVfs::empty();
        let path = VPath::parse("/watched").expect("path");

        let stream = vfs.watch(&path).expect("watch must succeed");
        let script = vfs.watch_script(&path);
        script.emit(event("/watched", WatchEventKind::Modified));

        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/watched", WatchEventKind::Modified)
        );
    }

    #[test]
    fn emit_error_delivers_typed_error_through_stream() {
        let vfs = FakeVfs::empty();
        let path = VPath::parse("/watched").expect("path");
        let script = vfs.watch_script(&path);
        let stream = vfs.watch(&path).expect("watch must succeed");

        script.emit_error(VfsError::Other {
            message: "watch backend died".into(),
        });

        match stream.recv().expect("event") {
            Err(VfsError::Other { message }) => assert_eq!(message, "watch backend died"),
            other => panic!("expected scripted error, got {other:?}"),
        }
    }

    #[test]
    fn close_terminates_stream_after_buffered_events_drain() {
        let vfs = FakeVfs::empty();
        let path = VPath::parse("/watched").expect("path");
        let script = vfs.watch_script(&path);
        let stream = vfs.watch(&path).expect("watch must succeed");

        script.emit(event("/watched", WatchEventKind::Created));
        script.close();

        // Buffered event still delivered first...
        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/watched", WatchEventKind::Created)
        );
        // ...then the stream reports termination, not a hang or panic.
        assert!(stream.recv().is_none());
    }

    #[test]
    fn multiple_watch_calls_on_same_path_share_the_script() {
        let vfs = FakeVfs::empty();
        let path = VPath::parse("/watched").expect("path");
        let script = vfs.watch_script(&path);

        let stream_a = vfs.watch(&path).expect("first watch");
        let stream_b = vfs.watch(&path).expect("second watch");

        script.emit(event("/watched", WatchEventKind::Created));

        assert_eq!(
            stream_a.recv().expect("event").expect("ok"),
            event("/watched", WatchEventKind::Created)
        );
        assert_eq!(
            stream_b.recv().expect("event").expect("ok"),
            event("/watched", WatchEventKind::Created)
        );
    }

    #[test]
    fn watch_script_is_usable_from_another_thread() {
        let vfs = FakeVfs::empty();
        let path = VPath::parse("/watched").expect("path");
        let script = vfs.watch_script(&path);
        let stream = vfs.watch(&path).expect("watch must succeed");

        let handle = std::thread::spawn(move || {
            script.emit(event("/watched", WatchEventKind::Created));
            script.close();
        });

        assert_eq!(
            stream.recv().expect("event").expect("ok"),
            event("/watched", WatchEventKind::Created)
        );
        assert!(stream.recv().is_none());
        handle.join().expect("emitter thread must not panic");
    }
}
