use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use quickthorn_vfs::{VPath, VfsProvider};

use crate::multi_rename::ImageMetadata;

/// One reader per workspace. A newly submitted preview replaces any waiting
/// request while a provider call for the prior preview is returning.
pub(super) struct ImageWorker {
    pending: Arc<Mutex<Option<Request>>>,
    wake: mpsc::SyncSender<()>,
}

struct Request {
    provider: Arc<dyn VfsProvider + Send + Sync>,
    paths: Vec<Option<VPath>>,
    publish: mpsc::Sender<(usize, ImageMetadata)>,
    cancelled: Arc<AtomicBool>,
}

pub(super) struct ImageResults {
    pub(super) rows: mpsc::Receiver<(usize, ImageMetadata)>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for ImageResults {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl ImageWorker {
    pub(super) fn spawn() -> io::Result<Self> {
        let pending = Arc::new(Mutex::new(None::<Request>));
        let state = Arc::clone(&pending);
        let (wake, requests) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("quickthorn-multi-rename-images".into())
            .spawn(move || {
                for () in requests {
                    let request = state.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(request) = request {
                        request.run();
                    }
                }
            })?;
        Ok(Self { pending, wake })
    }

    pub(super) fn submit(
        &self,
        provider: Arc<dyn VfsProvider + Send + Sync>,
        paths: Vec<Option<VPath>>,
    ) -> ImageResults {
        let (publish, rows) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let request = Request {
            provider,
            paths,
            publish,
            cancelled: Arc::clone(&cancelled),
        };
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
        let _ = self.wake.try_send(());
        ImageResults { rows, cancelled }
    }
}

impl Request {
    fn run(self) {
        for (index, path) in self.paths.into_iter().enumerate() {
            if self.cancelled.load(Ordering::Relaxed) {
                break;
            }
            let metadata = path.as_ref().map_or_else(ImageMetadata::default, |path| {
                ImageMetadata::read(self.provider.as_ref(), path, &self.cancelled)
            });
            if self.publish.send((index, metadata)).is_err() {
                break;
            }
        }
    }
}
