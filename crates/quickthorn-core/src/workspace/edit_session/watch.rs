use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc::Sender, Arc, Mutex, PoisonError};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::TaggedEvent;

#[derive(Clone)]
pub(super) struct ChangeNotifier {
    pub(super) sender: Sender<TaggedEvent>,
    pub(super) generation: Arc<AtomicU64>,
    pub(super) publication_lock: Arc<Mutex<()>>,
}

impl ChangeNotifier {
    pub(super) fn publish(&self) {
        // Watchers and workspace mutations share the counter. Serialize the
        // increment with the send so subscribers see generations in order.
        let _guard = self
            .publication_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self
            .sender
            .send(TaggedEvent::EditSessionsChanged { generation });
    }
}

pub(super) struct Watch {
    watcher: Option<RecommendedWatcher>,
    changed: Arc<AtomicBool>,
}

impl Watch {
    pub(super) fn start(dir: &Path, file: &Path, notifier: ChangeNotifier) -> Self {
        let changed = Arc::new(AtomicBool::new(false));
        let flag = changed.clone();
        let file_name = file.file_name().map(std::ffi::OsStr::to_owned);
        let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            if event
                .ok()
                .is_none_or(|event| touches_copy(&event, file_name.as_deref()))
            {
                flag.store(true, Ordering::Relaxed);
                notifier.publish();
            }
        })
        .ok()
        .and_then(|mut watcher| {
            watcher.watch(dir, RecursiveMode::NonRecursive).ok()?;
            Some(watcher)
        });
        Self { watcher, changed }
    }

    pub(super) fn take_activity(&self) -> bool {
        self.changed.swap(false, Ordering::Relaxed)
    }

    pub(super) fn stop(&mut self) {
        self.watcher.take();
    }
}

fn touches_copy(event: &Event, name: Option<&std::ffi::OsStr>) -> bool {
    // Hashing reads the copy; staging and manifest updates write siblings.
    // None of those should wake a frontend. A rename onto the copy does.
    event.need_rescan()
        || (!matches!(event.kind, EventKind::Access(_))
            && (event.paths.is_empty() || event.paths.iter().any(|path| path.file_name() == name)))
}
