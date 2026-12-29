//! Lazy visible-window enrichment for column sets and Thumbnails view
//! (ADR-0096 pattern): the listing publishes first, then two background
//! workers read image headers or decode thumbnails for the rows a frontend
//! asked to see. Nothing here runs during enumeration or sorting.
//!
//! Each window query replaces its tab's wanted set. Queued jobs nobody
//! wants any more are dropped before they start, so scrolling or navigating
//! cancels pending work. Results are cached by `(path, size, mtime)`, never
//! by `EntryId`, so a late result can only ever describe the file it read;
//! a finished job notifies only tabs that still want it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Cursor;

use base64::Engine as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use quickthorn_api::{
    ColumnCells, ColumnSetId, ColumnWindow, MediaCell, Row, ThumbnailCell, ThumbnailImage,
    ThumbnailSize, ThumbnailWindow,
};
use quickthorn_vfs::{EntryAttributes, VPath, VfsName, VfsProvider};

use super::tab::TabId;
use super::TaggedEvent;
use crate::multi_rename::image::ImageMetadata;

const WORKERS: usize = 2;
/// Media results kept; each is a few dozen bytes.
const MEDIA_CACHE_ENTRIES: usize = 4096;
/// Larger sources are not read at all.
const MAX_SOURCE_BYTES: u64 = 50 * 1024 * 1024;
/// Larger images are refused before any pixel buffer is allocated.
const MAX_DIMENSION: u32 = 16_384;
/// Decoder allocation cap: a 40-megapixel RGB photo fits, a bomb does not.
const MAX_DECODE_ALLOC: u64 = 128 * 1024 * 1024;

const MEDIA_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "tif", "tiff", "webp", "heic", "heif"];
const THUMBNAIL_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileKey {
    path: VPath,
    size: u64,
    mtime: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Media,
    Thumbnail(u32),
}

type WorkKey = (FileKey, Kind);

struct Job {
    /// Keyed on the workspace path, so equal provider paths on different
    /// mounts (`C:` and `D:`) never share a cache slot.
    key: WorkKey,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    /// The same file, relative to `provider`.
    read_path: VPath,
}

#[derive(Clone)]
enum Outcome {
    Media(MediaCell),
    Thumbnail(Option<Arc<ThumbnailImage>>),
}

#[derive(Default)]
struct State {
    queue: VecDeque<Job>,
    running: HashSet<WorkKey>,
    wanted: HashMap<TabId, HashSet<WorkKey>>,
    media: HashMap<FileKey, MediaCell>,
    media_order: VecDeque<FileKey>,
    thumbs: HashMap<(FileKey, u32), Option<Arc<ThumbnailImage>>>,
    thumb_order: VecDeque<(FileKey, u32)>,
    by_key: HashMap<String, Arc<ThumbnailImage>>,
    thumb_bytes: usize,
    thumb_cap: usize,
    generation: u64,
    /// Jobs that started reading a file — what tests count.
    started: u64,
}

impl State {
    fn wanted_by_anyone(&self, key: &WorkKey) -> bool {
        self.wanted.values().any(|keys| keys.contains(key))
    }

    fn store(&mut self, key: WorkKey, outcome: Outcome) {
        match (key.1, outcome) {
            (Kind::Media, Outcome::Media(cell)) => {
                if self.media.insert(key.0.clone(), cell).is_none() {
                    self.media_order.push_back(key.0);
                }
                while self.media_order.len() > MEDIA_CACHE_ENTRIES {
                    if let Some(old) = self.media_order.pop_front() {
                        self.media.remove(&old);
                    }
                }
            }
            (Kind::Thumbnail(px), Outcome::Thumbnail(thumb)) => {
                let slot = (key.0, px);
                if let Some(thumb) = &thumb {
                    self.thumb_bytes += thumb.png_base64.len();
                    self.by_key.insert(thumb.key.clone(), thumb.clone());
                }
                match self.thumbs.insert(slot.clone(), thumb) {
                    None => self.thumb_order.push_back(slot),
                    // A re-decode replaced an entry: release its bytes.
                    Some(Some(previous)) => {
                        self.thumb_bytes =
                            self.thumb_bytes.saturating_sub(previous.png_base64.len());
                        if self
                            .thumbs
                            .get(&slot)
                            .and_then(Option::as_ref)
                            .map(|t| &t.key)
                            != Some(&previous.key)
                        {
                            self.by_key.remove(&previous.key);
                        }
                    }
                    Some(None) => {}
                }
                self.evict_thumbnails();
            }
            _ => {}
        }
    }

    // ponytail: FIFO eviction, not true LRU; revisit if re-decodes show up in profiles.
    fn evict_thumbnails(&mut self) {
        while self.thumb_bytes > self.thumb_cap || self.thumb_order.len() > MEDIA_CACHE_ENTRIES {
            let Some(old) = self.thumb_order.pop_front() else {
                break;
            };
            if let Some(Some(thumb)) = self.thumbs.remove(&old) {
                self.thumb_bytes = self.thumb_bytes.saturating_sub(thumb.png_base64.len());
                self.by_key.remove(&thumb.key);
            }
        }
    }
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    stop: AtomicBool,
    events: Sender<TaggedEvent>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the window wants decorated.
pub(super) struct WindowRequest<'a> {
    pub tab: TabId,
    pub provider: Arc<dyn VfsProvider + Send + Sync>,
    /// The listed directory, relative to `provider`.
    pub directory: VPath,
    /// The same directory as the workspace names it (cache keys).
    pub workspace_directory: VPath,
    pub rows: &'a [Row],
    pub names: &'a [Option<VfsName>],
    pub attributes: &'a [Option<EntryAttributes>],
    pub column_set: ColumnSetId,
    /// `Some` in Thumbnails mode.
    pub thumbnails: Option<ThumbnailSize>,
}

pub(super) struct Enrichment {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
    pub auto_view: bool,
    pub list_only: bool,
    /// `ui.thumbnail_size`.
    pub thumbnail_size: ThumbnailSize,
    /// `ui.default_column_set`.
    pub default_column_set: ColumnSetId,
}

impl Enrichment {
    pub(super) fn new(events: Sender<TaggedEvent>) -> Self {
        let state = State {
            thumb_cap: mib(crate::settings::THUMBNAIL_CACHE_DEFAULT_MB),
            ..State::default()
        };
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                wake: Condvar::new(),
                stop: AtomicBool::new(false),
                events,
            }),
            workers: Vec::new(),
            auto_view: false,
            list_only: false,
            thumbnail_size: ThumbnailSize::default(),
            default_column_set: ColumnSetId::default(),
        }
    }

    /// Apply the `[ui]` enrichment settings.
    pub(super) fn configure(&mut self, ui: &crate::settings::UiSettings) {
        self.auto_view = ui.auto_view;
        self.thumbnail_size = ui.thumbnail_size;
        self.default_column_set = ui.default_column_set;
        self.set_cache_cap(ui.thumbnail_cache_max_mb);
    }

    pub(super) fn set_cache_cap(&self, megabytes: u32) {
        let mut state = self.shared.lock();
        state.thumb_cap = mib(megabytes);
        state.evict_thumbnails();
    }

    /// Stop wanting anything for `tab`; queued jobs only it wanted are dropped.
    pub(super) fn forget_tab(&self, tab: TabId) {
        let mut state = self.shared.lock();
        if state.wanted.remove(&tab).is_some() {
            prune_queue(&mut state);
        }
    }

    pub(super) fn thumbnail(&self, key: &str) -> Option<Box<ThumbnailImage>> {
        let state = self.shared.lock();
        state
            .by_key
            .get(key)
            .map(|thumb| Box::new((**thumb).clone()))
    }

    #[cfg(test)]
    pub(super) fn started_reads(&self) -> u64 {
        self.shared.lock().started
    }

    /// Tell frontends a tab's decorations changed shape (view mode or column
    /// set), so they re-query its window like after a finished read.
    pub(super) fn notify(&self, tab: TabId) {
        let generation = {
            let mut state = self.shared.lock();
            state.generation += 1;
            state.generation
        };
        let _ = self
            .shared
            .events
            .send(TaggedEvent::EnrichmentChanged { tab, generation });
    }

    /// Decorate one directory window and queue what is missing.
    pub(super) fn window(
        &mut self,
        request: WindowRequest<'_>,
    ) -> (Option<Box<ColumnWindow>>, Option<Box<ThumbnailWindow>>) {
        let want_media = request.column_set == ColumnSetId::Media;
        let want_attributes = request.column_set == ColumnSetId::Permissions;
        let px = request.thumbnails.map(ThumbnailSize::pixels);
        if !want_media && !want_attributes && px.is_none() {
            self.forget_tab(request.tab);
            return (None, None);
        }
        let local = request.provider.is_local_at(&request.directory);
        let mut wanted = HashSet::new();
        let mut jobs = Vec::new();
        let mut cells = Vec::with_capacity(request.rows.len());
        let mut thumbs = Vec::with_capacity(request.rows.len());
        let mut state = self.shared.lock();
        for (index, row) in request.rows.iter().enumerate() {
            let file = (!row.is_dir && !row.is_parent)
                .then(|| request.names.get(index).cloned().flatten())
                .flatten()
                .map(|name| {
                    let mut read_path = request.directory.clone();
                    read_path.push(name.clone());
                    let mut path = request.workspace_directory.clone();
                    path.push(name);
                    (
                        FileKey {
                            path,
                            size: row.size,
                            mtime: row.mtime,
                        },
                        read_path,
                    )
                });
            let mut cell = ColumnCells::default();
            if want_attributes && !row.is_parent {
                let flags = request.attributes.get(index).copied().flatten();
                cell.attributes = Some(attribute_letters(row, flags));
            }
            if want_media && local && has_extension(&row.name, MEDIA_EXTENSIONS) {
                if let Some((file, read_path)) = &file {
                    let key = (file.clone(), Kind::Media);
                    cell.media = Some(match state.media.get(file) {
                        Some(done) => done.clone(),
                        None => {
                            wanted.insert(key.clone());
                            jobs.push((key, read_path.clone()));
                            MediaCell::Pending
                        }
                    });
                }
            }
            cells.push(cell);
            let thumb = match (px, &file) {
                (Some(px), Some((file, read_path)))
                    if local
                        && row.size <= MAX_SOURCE_BYTES
                        && has_extension(&row.name, THUMBNAIL_EXTENSIONS) =>
                {
                    Some(match state.thumbs.get(&(file.clone(), px)) {
                        Some(Some(thumb)) => ThumbnailCell::Ready {
                            key: thumb.key.clone(),
                            width: thumb.width,
                            height: thumb.height,
                        },
                        Some(None) => ThumbnailCell::Unavailable,
                        None => {
                            let key = (file.clone(), Kind::Thumbnail(px));
                            wanted.insert(key.clone());
                            jobs.push((key, read_path.clone()));
                            ThumbnailCell::Pending
                        }
                    })
                }
                _ => None,
            };
            thumbs.push(thumb);
        }
        state.wanted.insert(request.tab, wanted);
        prune_queue(&mut state);
        let mut queued = false;
        for (key, read_path) in jobs {
            let already = state.running.contains(&key) || state.queue.iter().any(|j| j.key == key);
            if !already {
                state.queue.push_back(Job {
                    key,
                    provider: request.provider.clone(),
                    read_path,
                });
                queued = true;
            }
        }
        drop(state);
        if queued {
            self.ensure_workers();
            self.shared.wake.notify_all();
        }
        let columns = (want_media || want_attributes).then(|| {
            Box::new(ColumnWindow {
                set: request.column_set,
                cells,
            })
        });
        let thumbnails = request.thumbnails.map(|size| {
            Box::new(ThumbnailWindow {
                size,
                cells: thumbs,
            })
        });
        (columns, thumbnails)
    }

    fn ensure_workers(&mut self) {
        while self.workers.len() < WORKERS {
            let shared = self.shared.clone();
            match std::thread::Builder::new()
                .name("quickthorn-enrichment".into())
                .spawn(move || work(&shared))
            {
                Ok(handle) => self.workers.push(handle),
                Err(_) => break,
            }
        }
    }
}

impl Drop for Enrichment {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.lock().queue.clear();
        self.shared.wake.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn prune_queue(state: &mut State) {
    let queue = std::mem::take(&mut state.queue);
    state.queue = queue
        .into_iter()
        .filter(|job| state.wanted_by_anyone(&job.key))
        .collect();
}

fn work(shared: &Shared) {
    loop {
        let job = {
            let mut state = shared.lock();
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                if let Some(job) = state.queue.pop_front() {
                    // Claim it under the same lock, so a window query in
                    // between cannot queue the same read a second time.
                    state.running.insert(job.key.clone());
                    state.started += 1;
                    break job;
                }
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        let provider = job.provider.as_ref();
        let outcome = catch_unwind(AssertUnwindSafe(|| match job.key.1 {
            Kind::Media => Outcome::Media(read_media(provider, &job.read_path, &shared.stop)),
            Kind::Thumbnail(px) => Outcome::Thumbnail(decode_thumbnail(
                provider,
                &job.key.0,
                &job.read_path,
                px,
                &shared.stop,
            )),
        }))
        .unwrap_or(match job.key.1 {
            Kind::Media => Outcome::Media(MediaCell::Ready {
                width: None,
                height: None,
                taken: None,
            }),
            Kind::Thumbnail(_) => Outcome::Thumbnail(None),
        });
        let (tabs, generation) = {
            let mut state = shared.lock();
            state.running.remove(&job.key);
            let tabs: Vec<TabId> = state
                .wanted
                .iter()
                .filter(|(_, keys)| keys.contains(&job.key))
                .map(|(tab, _)| *tab)
                .collect();
            state.store(job.key, outcome);
            state.generation += 1;
            (tabs, state.generation)
        };
        for tab in tabs {
            let _ = shared
                .events
                .send(TaggedEvent::EnrichmentChanged { tab, generation });
        }
    }
}

fn read_media(provider: &dyn VfsProvider, path: &VPath, cancelled: &AtomicBool) -> MediaCell {
    let metadata = ImageMetadata::read(provider, path, cancelled);
    MediaCell::Ready {
        width: metadata.width,
        height: metadata.height,
        taken: metadata
            .date
            .map(|date| format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())),
    }
}

/// Decode one image into a PNG no larger than `px` on either edge. Every
/// failure (unreadable, corrupt, oversized, unsupported) is `None`.
fn decode_thumbnail(
    provider: &dyn VfsProvider,
    file: &FileKey,
    read_path: &VPath,
    px: u32,
    cancelled: &AtomicBool,
) -> Option<Arc<ThumbnailImage>> {
    if file.size > MAX_SOURCE_BYTES {
        return None;
    }
    let bytes = read_bounded(provider, read_path, cancelled)?;
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let thumb = decoded.thumbnail(px, px);
    let mut png = Vec::new();
    thumb
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(file.path.display().as_bytes());
    hasher.update(&file.size.to_le_bytes());
    hasher.update(&file.mtime.unwrap_or(i64::MIN).to_le_bytes());
    hasher.update(&px.to_le_bytes());
    let key = hasher.finalize().to_hex()[..32].to_owned();
    Some(Arc::new(ThumbnailImage {
        key,
        width: thumb.width(),
        height: thumb.height(),
        png_base64: base64::prelude::BASE64_STANDARD.encode(png),
    }))
}

fn read_bounded(
    provider: &dyn VfsProvider,
    path: &VPath,
    cancelled: &AtomicBool,
) -> Option<Vec<u8>> {
    if provider.is_online_only(path) {
        return None;
    }
    let mut handle = provider.read(path).ok()?;
    let mut bytes = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let read = handle.read(&mut buffer).ok()?;
        if read == 0 {
            return Some(bytes);
        }
        bytes.extend_from_slice(buffer.get(..read)?);
        if bytes.len() as u64 > MAX_SOURCE_BYTES {
            return None;
        }
    }
}

fn has_extension(name: &str, extensions: &[&str]) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        extensions
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// `rhsxl`, one letter per flag, `-` when unset or unknown.
fn attribute_letters(row: &Row, flags: Option<EntryAttributes>) -> String {
    let flags = flags.unwrap_or_default();
    [
        (flags.readonly == Some(true), 'r'),
        (row.is_hidden, 'h'),
        (flags.system == Some(true), 's'),
        (flags.executable == Some(true), 'x'),
        (row.is_symlink, 'l'),
    ]
    .into_iter()
    .map(|(set, letter)| if set { letter } else { '-' })
    .collect()
}

fn mib(megabytes: u32) -> usize {
    (megabytes as usize).saturating_mul(1024 * 1024)
}
