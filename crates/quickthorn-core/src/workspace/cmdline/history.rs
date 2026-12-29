use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_api::{
    CmdlineHistoryEntry, CmdlineHistoryWarning, CmdlineHistoryWindow, PaneSide, VPathRepr,
    MAX_CMDLINE_HISTORY_ENTRIES,
};
use serde::{Deserialize, Serialize};

use crate::store_lock::{acquire_store_lock, StoreLockError};
use crate::{CoreError, Result, Workspace};

const VERSION: u32 = 1;
const LIMIT: usize = MAX_CMDLINE_HISTORY_ENTRIES as usize;
const LOCK_WAIT: Duration = Duration::from_millis(250);
static NEXT_TICKET: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct History {
    path: Option<PathBuf>,
    writer: Mutex<()>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    // Keep deltas, so recovery can merge with other windows' writes.
    pending: Vec<Record>,
    // A finish can fail after its record is already on disk.
    exits: Vec<(String, i32)>,
    unavailable: bool,
}

#[derive(Default)]
struct Snapshot {
    entries: Vec<Record>,
    malformed: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    entry: CmdlineHistoryEntry,
    ticket: String,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    entries: Vec<Record>,
}

impl History {
    pub(super) fn open(path: PathBuf) -> Self {
        let state = match read(&path) {
            Ok(snapshot) => State {
                snapshot,
                ..State::default()
            },
            Err(_) => State {
                unavailable: true,
                ..State::default()
            },
        };
        Self {
            path: Some(path),
            state: Mutex::new(state),
            ..Self::default()
        }
    }

    pub(super) fn query(
        &self,
        cwd: &VPathRepr,
        prefix: Option<&str>,
        limit: u32,
    ) -> CmdlineHistoryWindow {
        let prefix = prefix.unwrap_or_default().to_lowercase();
        let limit = limit.min(MAX_CMDLINE_HISTORY_ENTRIES) as usize;
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let matching = |same_folder| {
            state
                .snapshot
                .entries
                .iter()
                .filter(move |record| (&record.entry.cwd == cwd) == same_folder)
        };
        let entries = matching(true)
            .chain(matching(false))
            .filter(|record| record.entry.line.to_lowercase().starts_with(&prefix))
            .take(limit)
            .map(|record| record.entry.clone())
            .collect();
        CmdlineHistoryWindow {
            entries,
            warning: if state.unavailable {
                Some(CmdlineHistoryWarning::StoreUnavailable)
            } else {
                state
                    .snapshot
                    .malformed
                    .then_some(CmdlineHistoryWarning::MalformedStore)
            },
        }
    }

    pub(super) fn record(&self, line: &str, cwd: VPathRepr, now: u64) -> Option<String> {
        if line.starts_with(' ') {
            return None;
        }
        let _writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let ticket = new_ticket();
        let record = Record {
            entry: CmdlineHistoryEntry {
                line: line.to_owned(),
                cwd,
                last_exit_code: None,
                last_run_at_unix_ms: now,
                use_count: 1,
            },
            ticket: ticket.clone(),
        };
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        merge_record(&mut state.snapshot.entries, record.clone());
        state.snapshot.entries.truncate(LIMIT);
        if self.path.is_some() {
            merge_record(&mut state.pending, record);
            state.pending.truncate(LIMIT);
            let State {
                snapshot, exits, ..
            } = &mut *state;
            exits.retain(|(ticket, _)| snapshot.entries.iter().any(|r| r.ticket == *ticket));
        }
        drop(state);
        drop(self.flush(LOCK_WAIT, |_| false));
        Some(ticket)
    }

    pub(super) fn finish(&self, ticket: String, code: i32) {
        let _writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let visible = set_exit(&mut state.snapshot.entries, &ticket, code);
        let pending = set_exit(&mut state.pending, &ticket, code);
        if self.path.is_none() || (!visible && !pending) {
            return;
        }
        if !pending {
            state.exits.push((ticket, code));
        }
        drop(state);
        drop(self.flush(LOCK_WAIT, |_| false));
    }

    fn retry(&self) {
        if !self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unavailable
        {
            return;
        }
        // History can retry storage. Completion only reads the in-memory view.
        if let Ok(_writer) = self.writer.try_lock() {
            drop(self.flush(Duration::ZERO, |_| false));
        }
    }

    fn change(&self, edit: impl FnOnce(&mut Vec<Record>) -> bool) -> Result<()> {
        let _writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        self.flush(LOCK_WAIT, edit)
    }

    // The writer mutex is held by the caller. Queries can still read the view
    // while the file lock or disk is busy.
    fn flush(&self, wait: Duration, edit: impl FnOnce(&mut Vec<Record>) -> bool) -> Result<()> {
        if let Some(path) = &self.path {
            let result = self.persist(path, wait, edit);
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.unavailable = result.is_err();
            let snapshot = result?;
            state.snapshot = snapshot;
            state.pending.clear();
            state.exits.clear();
        } else {
            edit(
                &mut self
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .snapshot
                    .entries,
            );
        }
        Ok(())
    }

    fn persist(
        &self,
        path: &Path,
        wait: Duration,
        edit: impl FnOnce(&mut Vec<Record>) -> bool,
    ) -> Result<Snapshot> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(history_io)?;
        }
        let _file = acquire_store_lock(
            &path.with_extension("lock"),
            wait,
            Instant::now,
            std::thread::sleep,
        )
        .map_err(|error| match error {
            StoreLockError::Busy => history_io("the history store is busy"),
            StoreLockError::Io { path, message } => history_io(format!("{path}: {message}")),
        })?;
        let mut snapshot = read(path).map_err(history_io)?;
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if snapshot.malformed && state.pending.is_empty() {
            return Ok(snapshot);
        }
        let mut changed = !state.pending.is_empty();
        for record in state.pending.iter().rev() {
            merge_record(&mut snapshot.entries, record.clone());
        }
        snapshot.entries.truncate(LIMIT);
        for (ticket, code) in &state.exits {
            changed |= set_exit(&mut snapshot.entries, ticket, *code);
        }
        drop(state);
        changed |= edit(&mut snapshot.entries);
        if changed {
            let document = File {
                version: VERSION,
                entries: std::mem::take(&mut snapshot.entries),
            };
            let bytes = serde_json::to_vec(&document).map_err(history_io)?;
            crate::atomic_file::write(path, &bytes).map_err(history_io)?;
            snapshot.entries = document.entries;
            snapshot.malformed = false;
        }
        Ok(snapshot)
    }
}

fn merge_record(entries: &mut Vec<Record>, mut record: Record) {
    let now = record.entry.last_run_at_unix_ms;
    if let Some(index) = entries
        .iter()
        .position(|r| r.entry.line == record.entry.line)
    {
        let use_count = entries[index]
            .entry
            .use_count
            .saturating_add(record.entry.use_count);
        if entries[index].entry.last_run_at_unix_ms > now {
            entries[index].entry.use_count = use_count;
            return;
        }
        entries.remove(index);
        record.entry.use_count = use_count;
    }
    let index = entries.partition_point(|r| r.entry.last_run_at_unix_ms > now);
    entries.insert(index, record);
}

fn set_exit(entries: &mut [Record], ticket: &str, code: i32) -> bool {
    let Some(record) = entries.iter_mut().find(|record| record.ticket == ticket) else {
        return false;
    };
    record.entry.last_exit_code = Some(code);
    true
}

fn read(path: &Path) -> io::Result<Snapshot> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(decode(&bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Snapshot::default()),
        Err(error) => Err(error),
    }
}

fn decode(bytes: &[u8]) -> Snapshot {
    let Ok(File {
        version: VERSION,
        mut entries,
    }) = serde_json::from_slice(bytes)
    else {
        return Snapshot {
            malformed: true,
            ..Snapshot::default()
        };
    };
    entries.sort_by_key(|record| std::cmp::Reverse(record.entry.last_run_at_unix_ms));
    entries.truncate(LIMIT);
    Snapshot {
        entries,
        malformed: false,
    }
}

fn history_io(error: impl std::fmt::Display) -> CoreError {
    CoreError::CmdlineHistoryIo {
        reason: error.to_string(),
    }
}

fn new_ticket() -> String {
    let clock = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    format!(
        "{}-{clock}-{}",
        std::process::id(),
        NEXT_TICKET.fetch_add(1, Ordering::Relaxed)
    )
}

impl Workspace {
    pub(crate) fn cmdline_history(
        &self,
        pane: PaneSide,
        prefix: Option<&str>,
        limit: u32,
    ) -> Result<CmdlineHistoryWindow> {
        let cwd = self.column(pane).active().file()?.path().display().into();
        self.cmdline.history.retry();
        Ok(self.cmdline.history.query(&cwd, prefix, limit))
    }

    pub(crate) fn forget_cmdline(&self, line: &str) -> Result<()> {
        self.cmdline.history.change(|entries| {
            let len = entries.len();
            entries.retain(|record| record.entry.line != line);
            entries.len() != len
        })
    }

    pub(crate) fn clear_cmdline(&self) -> Result<()> {
        self.cmdline.history.change(|entries| {
            let changed = !entries.is_empty();
            entries.clear();
            changed
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt as _;

    use super::*;

    #[test]
    fn finish_only_write_failure_recovers_without_resurrecting_a_forgotten_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cmdline_history.json");
        let history = History::open(path.clone());
        let cwd = VPathRepr::from("/");
        let query = |history: &History| history.query(&cwd, None, MAX_CMDLINE_HISTORY_ENTRIES);
        let ticket = history.record("echo status", cwd.clone(), 1).unwrap();
        let forgotten = history.record("echo forget", cwd.clone(), 2).unwrap();

        // Permit reading the file but deny the atomic replacement on Windows.
        const FILE_SHARE_READ: u32 = 1;
        let blocker = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        history.finish(ticket, 7);
        history.finish(forgotten, 8);
        let degraded = query(&history);
        assert_eq!(
            degraded.warning,
            Some(CmdlineHistoryWarning::StoreUnavailable)
        );
        assert_eq!(degraded.entries[0].last_exit_code, Some(8));
        assert_eq!(degraded.entries[1].last_exit_code, Some(7));
        let other = History::open(path.clone());
        assert!(query(&other)
            .entries
            .iter()
            .all(|entry| entry.last_exit_code.is_none()));
        drop(blocker);

        other
            .change(|entries| {
                entries.retain(|record| record.entry.line != "echo forget");
                true
            })
            .unwrap();
        history.retry();
        let recovered = query(&History::open(path));
        assert_eq!(recovered.warning, None);
        assert_eq!(recovered.entries.len(), 1);
        assert_eq!(recovered.entries[0].line, "echo status");
        assert_eq!(recovered.entries[0].last_exit_code, Some(7));
        assert_eq!(recovered.entries[0].use_count, 1);
    }
}
