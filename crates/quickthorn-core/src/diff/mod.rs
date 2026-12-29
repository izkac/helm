//! One read-only comparison worker with one replaceable binary window request.

mod binary;
#[cfg(test)]
#[path = "tests.rs"]
mod diff_tests;
mod text;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc::Sender, Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, DiffBinaryReason, DiffHexRow, DiffMode, DiffRows, DiffStatus, DiffWindowAnswer,
    DIFF_HEX_ROW_BYTES,
};
use quickthorn_vfs::{FileType, ReadHandle, TargetKind, VPath, VfsError, VfsProvider};

use crate::{CoreError, TaggedEvent};

use binary::{binary_scan, binary_window, check_cancel, BinarySummary, ReadFailure};
use text::{read_text, TextDiff};

pub(crate) use text::MAX_TEXT_BYTES;

#[cfg(test)]
use binary::CHUNK_BYTES;

#[derive(Clone, Copy, Default)]
pub(crate) struct TextOptions {
    pub ignore_whitespace: bool,
    pub ignore_case: bool,
}

/// Work that runs on the comparison worker before reading, such as writing
/// Git versions to temporary files. The returned guard lives as long as the
/// worker reads those files.
pub(crate) type Prepare = Box<dyn FnOnce(&AtomicBool) -> Result<Box<dyn Send>, ApiError> + Send>;

pub(crate) struct Input {
    pub absolute: VPath,
    pub relative: VPath,
    pub provider: Arc<dyn VfsProvider + Send + Sync>,
}

impl Input {
    fn handle(&self, side: usize) -> Result<ReadHandle, ReadFailure> {
        self.provider
            .read(&self.relative)
            .map_err(|error| ReadFailure::Provider { side, error })
    }
}

/// Hash a file through the same cancellable chunk reader as binary comparison.
/// The expected size also caps a stream whose file grows during inspection.
pub(crate) fn hash_contents(
    provider: &dyn VfsProvider,
    path: &VPath,
    expected: u64,
    cancel: &AtomicBool,
    bytes_read: &std::sync::atomic::AtomicU64,
) -> Result<(blake3::Hash, u64), String> {
    check_cancel(cancel).map_err(|_| "Directory comparison cancelled".to_owned())?;
    let handle = provider.read(path).map_err(|error| error.to_string())?;
    hash_open_file(handle, expected, cancel, bytes_read)
}

pub(crate) fn hash_open_file(
    mut handle: ReadHandle,
    expected: u64,
    cancel: &AtomicBool,
    bytes_read: &std::sync::atomic::AtomicU64,
) -> Result<(blake3::Hash, u64), String> {
    let mut buffer = vec![0; binary::CHUNK_BYTES];
    let mut hash = blake3::Hasher::new();
    let mut size = 0_u64;
    loop {
        let max_read = expected.saturating_sub(size).saturating_add(1);
        let want = max_read.min(buffer.len() as u64) as usize;
        let count =
            binary::read(0, &mut handle, &mut buffer[..want], cancel).map_err(
                |error| match error {
                    ReadFailure::Cancelled => "Directory comparison cancelled".into(),
                    ReadFailure::Provider { error, .. } => error.to_string(),
                },
            )?;
        if count == 0 {
            return Ok((hash.finalize(), size));
        }
        size = size.saturating_add(count as u64);
        bytes_read.fetch_add(count as u64, Ordering::Relaxed);
        if size > expected {
            return Err("File size changed during inspection".into());
        }
        hash.update(&buffer[..count]);
    }
}

enum Outcome {
    Comparing,
    Text(TextDiff),
    Binary(DiffBinaryReason, BinarySummary),
    Cancelled,
    Failed(ApiError),
}

type WindowRange = (u64, u32);

struct State {
    bytes: [u64; 2],
    outcome: Outcome,
    requested: Option<WindowRange>,
    loading: Option<WindowRange>,
    cached: Option<(WindowRange, Result<Vec<DiffHexRow>, ApiError>)>,
}

struct WorkerState {
    state: Mutex<State>,
    changed: Condvar,
    cancel: AtomicBool,
    session: u64,
    events: Sender<TaggedEvent>,
}

impl WorkerState {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn publish(&self) {
        let _ = self.events.send(TaggedEvent::DiffChanged {
            session: self.session,
        });
    }
}

pub(crate) struct DiffSession {
    paths: [VPath; 2],
    labels: Option<[String; 2]>,
    shared: Arc<WorkerState>,
    worker: Option<JoinHandle<()>>,
}

impl DiffSession {
    pub(crate) fn start(
        session: u64,
        pair: [Input; 2],
        options: TextOptions,
        limit: usize,
        events: Sender<TaggedEvent>,
    ) -> std::io::Result<Self> {
        Self::start_prepared(session, pair, options, limit, events, None, None)
    }

    /// [`Self::start`] with side captions and a worker step that runs first.
    pub(crate) fn start_prepared(
        session: u64,
        pair: [Input; 2],
        options: TextOptions,
        limit: usize,
        events: Sender<TaggedEvent>,
        labels: Option<[String; 2]>,
        prepare: Option<Prepare>,
    ) -> std::io::Result<Self> {
        let paths = [pair[0].absolute.clone(), pair[1].absolute.clone()];
        let shared = Arc::new(WorkerState {
            state: Mutex::new(State {
                bytes: [0; 2],
                outcome: Outcome::Comparing,
                requested: None,
                loading: None,
                cached: None,
            }),
            changed: Condvar::new(),
            cancel: AtomicBool::new(false),
            session,
            events,
        });
        let state = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("quickthorn-diff".into())
            .spawn(move || run(pair, options, limit, prepare, &state))?;
        Ok(Self {
            paths,
            labels,
            shared,
            worker: Some(worker),
        })
    }

    pub(crate) fn cancel(&self) {
        let mut state = self.shared.lock();
        if matches!(state.outcome, Outcome::Cancelled | Outcome::Failed(_)) {
            return;
        }
        self.shared.cancel.store(true, Ordering::Relaxed);
        state.outcome = Outcome::Cancelled;
        state.cached = None;
        state.requested = None;
        self.shared.changed.notify_one();
        self.shared.publish();
    }

    pub(crate) fn paths_for(&self, session: u64) -> Option<[VPath; 2]> {
        (self.shared.session == session).then(|| self.paths.clone())
    }

    pub(crate) fn retire(mut self) -> Option<JoinHandle<()>> {
        self.cancel();
        self.worker.take()
    }

    pub(crate) fn window(&self, offset: u64, len: u32) -> DiffWindowAnswer {
        let mut state = self.shared.lock();
        let mut answer = DiffWindowAnswer {
            session: self.shared.session,
            left: self.paths[0].display().into(),
            right: self.paths[1].display().into(),
            labels: self.labels.clone(),
            status: DiffStatus::Comparing,
            bytes_read: state.bytes,
            mode: None,
            encodings: None,
            binary_reason: None,
            different_bytes: None,
            total_rows: None,
            hunk_count: None,
            previous_hunk: None,
            next_hunk: None,
            window_pending: false,
            window: None,
            error: None,
        };
        match &state.outcome {
            Outcome::Comparing => {}
            Outcome::Cancelled => answer.status = DiffStatus::Cancelled,
            Outcome::Failed(error) => {
                answer.status = DiffStatus::Failed;
                answer.error = Some(error.clone());
            }
            Outcome::Text(diff) => {
                answer.status = DiffStatus::Ready;
                answer.mode = Some(DiffMode::Text);
                answer.encodings = Some(diff.encodings());
                answer.total_rows = Some(diff.total_rows());
                answer.hunk_count = Some(diff.hunks.len() as u32);
                let before = diff.hunks.partition_point(|&start| start < offset);
                answer.previous_hunk = before.checked_sub(1).map(|index| diff.hunks[index]);
                answer.next_hunk = diff
                    .hunks
                    .get(diff.hunks.partition_point(|&start| start <= offset))
                    .copied();
                answer.window = Some(DiffRows::Text {
                    rows: diff.window(offset, len),
                });
            }
            Outcome::Binary(reason, summary) => {
                let bytes = summary.sizes[0].max(summary.sizes[1]);
                answer.status = DiffStatus::Ready;
                answer.mode = Some(DiffMode::Binary);
                answer.binary_reason = Some(*reason);
                answer.different_bytes = Some(summary.different_bytes);
                answer.total_rows = Some(bytes.div_ceil(DIFF_HEX_ROW_BYTES as u64));
                if len == 0 || offset >= bytes {
                    answer.window = Some(DiffRows::Binary { rows: Vec::new() });
                } else {
                    let range = (offset, len);
                    match &state.cached {
                        Some((cached, Ok(rows))) if *cached == range => {
                            answer.window = Some(DiffRows::Binary { rows: rows.clone() });
                        }
                        Some((cached, Err(error))) if *cached == range => {
                            answer.error = Some(error.clone());
                            // Deliver the failure once. A later query can reread this range.
                            state.cached = None;
                        }
                        _ => {
                            answer.window_pending = true;
                            if state.loading != Some(range) {
                                state.requested = Some(range);
                                self.shared.changed.notify_one();
                            }
                        }
                    }
                }
            }
        }
        answer
    }
}

impl Drop for DiffSession {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
        // Synchronize with the worker before notifying, so it cannot miss
        // cancellation between its condition check and sleeping.
        let _state = self.shared.lock();
        self.shared.changed.notify_one();
    }
}

fn api_failure(pair: &[Input; 2], side: usize, error: VfsError) -> ApiError {
    let mut wire = ApiError::from(CoreError::Vfs(error));
    wire.target = Some(pair[side].absolute.display());
    wire
}

fn run(
    pair: [Input; 2],
    options: TextOptions,
    limit: usize,
    prepare: Option<Prepare>,
    shared: &WorkerState,
) {
    let _guard = match prepare.map(|prepare| prepare(&shared.cancel)) {
        Some(Err(error)) => {
            let mut state = shared.lock();
            if !shared.cancel.load(Ordering::Relaxed) {
                state.outcome = Outcome::Failed(error);
                drop(state);
                shared.publish();
            }
            return;
        }
        Some(Ok(guard)) => Some(guard),
        None => None,
    };
    let mut last_event = Instant::now();
    let mut progress = |bytes: [u64; 2]| {
        shared.lock().bytes = bytes;
        if last_event.elapsed() >= Duration::from_millis(100) {
            shared.publish();
            last_event = Instant::now();
        }
    };
    let comparison = compare(&pair, options, limit, &shared.cancel, &mut progress);
    let mut state = shared.lock();
    if shared.cancel.load(Ordering::Relaxed) {
        return;
    }
    state.outcome = match comparison {
        Ok(outcome) => outcome,
        Err(ReadFailure::Cancelled) => Outcome::Cancelled,
        Err(ReadFailure::Provider { side, error }) => {
            Outcome::Failed(api_failure(&pair, side, error))
        }
    };
    let binary = matches!(state.outcome, Outcome::Binary(..));
    drop(state);
    shared.publish();
    if binary {
        serve_binary_windows(pair, shared);
    }
}

fn compare(
    pair: &[Input; 2],
    options: TextOptions,
    limit: usize,
    cancel: &AtomicBool,
    progress: &mut impl FnMut([u64; 2]),
) -> Result<Outcome, ReadFailure> {
    let mut sizes = [0; 2];
    for (side, input) in pair.iter().enumerate() {
        check_cancel(cancel)?;
        let metadata = input
            .provider
            .metadata(&input.relative)
            .map_err(|error| ReadFailure::Provider { side, error })?;
        if !matches!(
            metadata.file_type,
            FileType::File
                | FileType::Symlink {
                    target: Some(TargetKind::File)
                }
        ) {
            return Err(ReadFailure::Provider {
                side,
                error: VfsError::Other {
                    message: "File comparison requires a regular file".into(),
                },
            });
        }
        sizes[side] = metadata.size;
    }
    let mut read = [0; 2];
    let mut attempt_text = || {
        if sizes.into_iter().any(|size| size > limit as u64) {
            return Ok(Err(DiffBinaryReason::TextSizeLimit));
        }
        let left = read_text(0, pair[0].handle(0)?, limit, cancel, |n| {
            read[0] = n;
            progress(read);
        })?;
        let left = match left {
            Ok(left) => left,
            Err(reason) => return Ok(Err(reason)),
        };
        let right = read_text(1, pair[1].handle(1)?, limit, cancel, |n| {
            read[1] = n;
            progress(read);
        })?;
        let right = match right {
            Ok(right) => right,
            Err(reason) => return Ok(Err(reason)),
        };
        let diff = TextDiff::build([left, right], options, cancel)?;
        Ok(diff.ok_or(DiffBinaryReason::TextWorkLimit))
    };
    match attempt_text()? {
        Ok(diff) => Ok(Outcome::Text(diff)),
        Err(reason) => {
            check_cancel(cancel)?;
            let binary = binary_scan([pair[0].handle(0)?, pair[1].handle(1)?], cancel, |n| {
                progress([n[0].max(read[0]), n[1].max(read[1])]);
            })?;
            Ok(Outcome::Binary(reason, binary))
        }
    }
}

fn serve_binary_windows(pair: [Input; 2], shared: &WorkerState) {
    loop {
        let mut state = shared.lock();
        while state.requested.is_none() && !shared.cancel.load(Ordering::Relaxed) {
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        let Some(range) = state.requested.take() else {
            return;
        };
        state.loading = Some(range);
        drop(state);
        let result = (|| {
            check_cancel(&shared.cancel)?;
            binary_window(
                [pair[0].handle(0)?, pair[1].handle(1)?],
                range.0,
                range.1,
                &shared.cancel,
            )
        })();
        let result = match result {
            Ok(rows) => Ok(rows),
            Err(ReadFailure::Cancelled) => return,
            Err(ReadFailure::Provider { side, error }) => Err(api_failure(&pair, side, error)),
        };
        let mut state = shared.lock();
        if shared.cancel.load(Ordering::Relaxed) {
            return;
        }
        state.loading = None;
        state.cached = Some((range, result));
        drop(state);
        shared.publish();
    }
}
