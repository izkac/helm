//! Shared fixture, journal reader and result snapshots for the parallel batch
//! executor tests (`copy-engine-throughput` tasks 5.2–5.4:
//! `tests/parallel_batch.rs`, `tests/parallel_batch_stop.rs`,
//! `tests/parallel_batch_undo.rs`).
//!
//! Every expected value these helpers feed an assertion is derived from the
//! fixture or from a width-one run of the same job — never typed in.

#![allow(dead_code, clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::JobId;
use quickthorn_ops::{
    Engine, FileOutcomeRow, ItemAction, Journal, PlanItem, ProviderIdentity, UndoEffect,
    MAX_FILE_OUTCOME_WINDOW,
};
use quickthorn_vfs::{FileType, ListOptions, VPath, VfsProvider};

/// Largest copy the engine may run inside a batch (design D6).
pub const BATCH_COPY_LIMIT: u64 = 16 * 1024 * 1024;
/// Most items one copy, move or delete batch takes.
pub const BATCH_ITEM_CAP: usize = 4096;
/// Most directories one creation batch takes.
pub const ENSURE_DIR_BATCH_CAP: usize = 1024;

pub fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// Distinct, name-derived bytes of a name-derived length, so a file copied to
/// the wrong place or truncated is visible in a tree comparison.
pub fn content(name: &str) -> Vec<u8> {
    let seed = name.bytes().fold(7u64, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(u64::from(byte))
    });
    let len = 16 + (seed % 97) as usize;
    (0..len)
        .map(|offset| b'a' + ((seed as usize).wrapping_add(offset) % 26) as u8)
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TestBatchKind {
    FileWork,
    Move,
    EnsureDir,
    RemoveDir,
}

fn test_batch_kind(item: &PlanItem) -> Option<TestBatchKind> {
    if item.is_guarded() {
        return None;
    }
    match item.action() {
        // The runs here overwrite, so a taken name needs no decision.
        ItemAction::CopyFile if item.bytes() <= BATCH_COPY_LIMIT => Some(TestBatchKind::FileWork),
        ItemAction::Remove if !item.is_directory_step() => Some(TestBatchKind::FileWork),
        ItemAction::Remove if item.is_directory_step() => Some(TestBatchKind::RemoveDir),
        ItemAction::EnsureDir if item.collision().is_none() => Some(TestBatchKind::EnsureDir),
        ItemAction::MoveEntry => Some(TestBatchKind::Move),
        _ => None,
    }
}

fn paths_overlap(a: &VPath, b: &VPath) -> bool {
    let sa = a.segments();
    let sb = b.segments();
    let min = sa.len().min(sb.len());
    min > 0 && sa[..min] == sb[..min]
}

/// The batches a width > 1 run of `items` must journal, in order: every
/// maximal homogeneous run of eligible items (with non-nested path checks for
/// directories and moves), split at the kind's cap, keeping pieces of two or
/// more (a lone eligible item runs serially).
pub fn expected_batches(items: &[PlanItem]) -> Vec<Vec<usize>> {
    let mut batches = Vec::new();
    let mut index = 0;
    while index < items.len() {
        let Some(kind) = test_batch_kind(&items[index]) else {
            index += 1;
            continue;
        };
        let cap = match kind {
            TestBatchKind::EnsureDir => ENSURE_DIR_BATCH_CAP,
            _ => BATCH_ITEM_CAP,
        };
        let mut run = Vec::new();
        let mut touched: Vec<&VPath> = Vec::new();
        while index < items.len() && run.len() < cap {
            let item = &items[index];
            if test_batch_kind(item) != Some(kind) {
                break;
            }
            if matches!(
                kind,
                TestBatchKind::Move | TestBatchKind::EnsureDir | TestBatchKind::RemoveDir
            ) {
                let target = item.target();
                let source = item.source();
                let conflict = touched.iter().any(|p| paths_overlap(p, target))
                    || source.is_some_and(|s| {
                        paths_overlap(s, target) || touched.iter().any(|p| paths_overlap(p, s))
                    });
                if conflict {
                    break;
                }
                touched.push(target);
                if let Some(s) = source {
                    touched.push(s);
                }
            }
            run.push(index);
            index += 1;
        }
        if run.len() >= 2 {
            batches.push(run);
        }
    }
    batches
}

// ------------------------------------------------------------- journal ---

/// One job's item records, with the journal line each sits on.
#[derive(Debug, Default)]
pub struct JournalView {
    /// `(line, index)` for every serial `Started` record.
    pub serial_started: Vec<(usize, usize)>,
    /// `(line, indices)` for every `StartedBatch` record.
    pub batches: Vec<(usize, Vec<usize>)>,
    /// `(line, index)` for every `Finished` record.
    pub finished: Vec<(usize, usize)>,
}

impl JournalView {
    /// The first line that started `index`, serially or in a batch.
    pub fn first_start(&self, index: usize) -> Option<usize> {
        let serial = self
            .serial_started
            .iter()
            .filter(|(_, i)| *i == index)
            .map(|(line, _)| *line);
        let batched = self
            .batches
            .iter()
            .filter(|(_, items)| items.contains(&index))
            .map(|(line, _)| *line);
        serial.chain(batched).min()
    }

    /// Every line that started `index`, in order.
    pub fn starts(&self, index: usize) -> Vec<usize> {
        let mut lines: Vec<usize> = self
            .serial_started
            .iter()
            .filter(|(_, i)| *i == index)
            .map(|(line, _)| *line)
            .chain(
                self.batches
                    .iter()
                    .filter(|(_, items)| items.contains(&index))
                    .map(|(line, _)| *line),
            )
            .collect();
        lines.sort_unstable();
        lines
    }

    /// The line that recorded `index` finished, if exactly one did.
    pub fn finish(&self, index: usize) -> Option<usize> {
        let lines: Vec<usize> = self
            .finished
            .iter()
            .filter(|(_, i)| *i == index)
            .map(|(line, _)| *line)
            .collect();
        match lines.as_slice() {
            [line] => Some(*line),
            _ => None,
        }
    }

    pub fn finish_count(&self, index: usize) -> usize {
        self.finished.iter().filter(|(_, i)| *i == index).count()
    }

    pub fn batch_indices(&self) -> Vec<Vec<usize>> {
        self.batches
            .iter()
            .map(|(_, items)| items.clone())
            .collect()
    }
}

/// Parse `path` and keep job `job`'s item records.
pub fn read_journal(path: &Path, job: JobId) -> JournalView {
    let text = std::fs::read_to_string(path).expect("read journal");
    let job = job.get();
    let mut view = JournalView::default();
    for (line, raw) in text.lines().enumerate() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        let is_job = |record: &serde_json::Value| record["job"].as_u64() == Some(job);
        let index = |record: &serde_json::Value| record["index"].as_u64().expect("index") as usize;
        if let Some(record) = value.get("Started").filter(|r| is_job(r)) {
            view.serial_started.push((line, index(record)));
        } else if let Some(record) = value.get("StartedBatch").filter(|r| is_job(r)) {
            let items = record["items"]
                .as_array()
                .expect("batch items")
                .iter()
                .map(index)
                .collect();
            view.batches.push((line, items));
        } else if let Some(record) = value.get("Finished").filter(|r| is_job(r)) {
            view.finished.push((line, index(record)));
        }
    }
    view
}

// ------------------------------------------------------------ snapshots ---

/// Everything under `root`, relative path → `Some(bytes)` for a file,
/// `None` for a directory.
pub fn tree(vfs: &dyn VfsProvider, root: &VPath) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut pending = vec![(root.clone(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        let entries = vfs
            .list(&dir, ListOptions::default())
            .expect("list")
            .map(|entry| entry.expect("entry"))
            .collect::<Vec<_>>();
        for entry in entries {
            let mut path = dir.clone();
            path.push(entry.name.clone());
            let relative = format!("{prefix}/{}", entry.name.display());
            if matches!(entry.metadata.file_type, FileType::Dir) {
                out.insert(relative.clone(), None);
                pending.push((path, relative));
            } else {
                let bytes = vfs
                    .read(&path)
                    .expect("open read")
                    .read_to_end()
                    .expect("read file");
                out.insert(relative, Some(bytes));
            }
        }
    }
    out
}

/// Every file-outcome row of `job`, paged through the public window.
pub fn file_rows(engine: &Engine, job: JobId) -> Vec<FileOutcomeRow> {
    let total = engine.file_outcomes(job, 0, 0).expect("window").total;
    let mut rows = Vec::new();
    while (rows.len() as u64) < total {
        let window = engine
            .file_outcomes(job, rows.len() as u64, MAX_FILE_OUTCOME_WINDOW)
            .expect("window");
        assert!(!window.rows.is_empty(), "a window short of the total");
        rows.extend(window.rows);
    }
    rows
}

/// An undo effect with its proof left out: proofs are minted from the
/// medium's global revision counter, which counts mutations in the order
/// they happened, so two runs that complete items in a different order mint
/// different proof tokens for the same effect. Kind and paths are what
/// order-and-content equality is about; the proofs are exercised by actually
/// undoing.
pub fn effect_shape(effect: &UndoEffect) -> (String, String) {
    match effect {
        UndoEffect::Created { target, .. } => ("created".to_owned(), target.path().display()),
        UndoEffect::Replaced { target, backup, .. } => (
            format!("replaced(backup item {})", backup.item_index()),
            target.path().display(),
        ),
        UndoEffect::Relocated { from, to, .. } => (
            format!("relocated from {}", from.path().display()),
            to.path().display(),
        ),
        UndoEffect::LinkCreated { target, .. } => ("link".to_owned(), target.path().display()),
        UndoEffect::Trashed { original, .. } => ("trashed".to_owned(), original.path().display()),
        UndoEffect::MovedCrossVolume { from, to, .. } => (
            format!("moved-xvol from {}", from.path().display()),
            to.path().display(),
        ),
        UndoEffect::MovedCrossVolumeDir { from, to, .. } => (
            format!("moved-xvol-dir from {}", from.path().display()),
            to.path().display(),
        ),
    }
}

pub fn effect_shapes(effects: &[UndoEffect]) -> Vec<(String, String)> {
    effects.iter().map(effect_shape).collect()
}

// --------------------------------------------------------------- engine ---

pub fn open_engine(vfs: Arc<dyn VfsProvider + Send + Sync>, journal: &Path) -> Engine {
    Engine::open_with_provider_identity(
        vfs,
        ProviderIdentity::new("fake:parallel-batch"),
        Journal::open(journal).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
}

/// Poll `condition` until it holds or `timeout` elapses.
pub fn eventually(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
