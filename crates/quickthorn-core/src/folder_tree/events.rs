use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, PoisonError};

use crate::workspace::TaggedEvent;

use super::TreeViewId;

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Notifications can come from the workspace or a listing worker. Assign
/// and send generations under the same lock so subscribers see them in order.
pub(super) struct TreeEvents {
    sender: Sender<TaggedEvent>,
    views: Mutex<HashMap<TreeViewId, u64>>,
}

impl TreeEvents {
    pub(super) fn new(sender: Sender<TaggedEvent>) -> Self {
        Self {
            sender,
            views: Mutex::default(),
        }
    }

    pub(super) fn update_view(&self, view: TreeViewId, visible: bool) {
        let mut views = self.views.lock().unwrap_or_else(PoisonError::into_inner);
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        if visible {
            views.insert(view, generation);
        } else {
            views.remove(&view);
        }
        self.send(view, generation);
    }

    pub(super) fn generation(&self, view: TreeViewId) -> u64 {
        self.views
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&view)
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn invalidate_all(&self) {
        let mut views = self.views.lock().unwrap_or_else(PoisonError::into_inner);
        self.send_all(&mut views);
    }

    pub(super) fn complete_load(&self, reported: &AtomicBool) {
        let mut views = self.views.lock().unwrap_or_else(PoisonError::into_inner);
        // The worker can notify an idle workspace. A query may discover
        // completion first, so it uses the same one-shot notification.
        if !reported.swap(true, Ordering::Relaxed) {
            self.send_all(&mut views);
        }
    }

    fn send_all(&self, views: &mut HashMap<TreeViewId, u64>) {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        for (&view, current) in views {
            *current = generation;
            self.send(view, generation);
        }
    }

    fn send(&self, view: TreeViewId, generation: u64) {
        let _ = self
            .sender
            .send(TaggedEvent::FolderTreeChanged { view, generation });
    }
}
