//! Opt-in JSONL trace of eligible visits.
//!
//! Lines stay in memory until the suggestions store is flushed or a debounced
//! write lands. Navigation never opens the file. Only byte/line bounds and the
//! terminal marker are inspected; trace records never drive product behavior.

use std::io::{Read, Write};
use std::path::PathBuf;

use super::{recorded_gate, SuggestionDay};

/// Where eligible visits are appended when a frontend opts in.
///
/// `None` on attach writes nothing. The file is created on flush, not during
/// navigation.
#[derive(Debug, Clone)]
pub struct TraceSink {
    path: PathBuf,
    limits: TraceLimits,
}

impl TraceSink {
    /// Caps from the compiled gate record.
    pub fn from_path(path: PathBuf) -> Self {
        Self::with_limits(path, TraceLimits::recorded())
    }

    /// Caps chosen by a test so the bound can be hit without a 64 MiB file.
    pub fn with_limits(path: PathBuf, limits: TraceLimits) -> Self {
        Self { path, limits }
    }

    pub fn limits(&self) -> TraceLimits {
        self.limits
    }

    pub(crate) fn into_log(self) -> TraceLog {
        TraceLog::open(self.path, self.limits)
    }
}

/// Line and byte caps. Production uses the gate record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceLimits {
    pub max_lines: u64,
    pub max_bytes: u64,
}

impl TraceLimits {
    fn recorded() -> Self {
        match recorded_gate() {
            Ok(gate) => Self {
                max_lines: gate.trace.max_lines,
                max_bytes: gate.trace.max_bytes,
            },
            Err(_) => Self {
                max_lines: 200_000,
                max_bytes: 67_108_864,
            },
        }
    }
}

/// How the queued navigation was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VisitOrigin {
    Jump,
    Adjacent,
    History,
}

impl VisitOrigin {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Jump => "jump",
            Self::Adjacent => "adjacent",
            Self::History => "history",
        }
    }
}

/// In-memory trace flushed with the suggestions store.
#[derive(Debug)]
pub(crate) struct TraceLog {
    path: PathBuf,
    limits: TraceLimits,
    lines: Vec<String>,
    bytes: u64,
    stopped: bool,
    next_seq: u64,
    session: u64,
    file_lines: u64,
    file_bytes: u64,
}

impl TraceLog {
    pub(crate) fn open(path: PathBuf, limits: TraceLimits) -> Self {
        let bounds = std::fs::File::open(&path)
            .and_then(|mut file| inspect_bounds(&mut file, limits))
            .unwrap_or_default();
        // Reuse Quickthorn's opaque time/sequence/pid identity. The evaluator treats
        // sessions as keys, never as a chronology or a global sequence.
        let id = super::new_instance_id();
        let session = u64::from_str_radix(&id[1..], 16).unwrap_or(0);
        Self {
            path,
            limits,
            lines: Vec::new(),
            bytes: 0,
            stopped: bounds.stopped,
            next_seq: 1,
            session,
            file_lines: bounds.lines,
            file_bytes: bounds.bytes,
        }
    }

    pub(crate) fn push(
        &mut self,
        day: &str,
        tab: u64,
        origin: VisitOrigin,
        favorite: bool,
        path: &str,
    ) {
        if self.stopped {
            return;
        }
        let line = format!(
            r#"{{"v":1,"seq":{seq},"day":{day},"session":{session},"tab":{tab},"origin":"{origin}","favorite":{favorite},"path":{path}}}"#,
            seq = self.next_seq,
            day = json_string(day),
            session = self.session,
            origin = origin.as_str(),
            favorite = if favorite { "true" } else { "false" },
            path = json_string(path),
        );
        let marker = marker_line();
        let line_bytes = bytes_of(&line);
        let marker_bytes = bytes_of(&marker);
        let next_lines = self
            .file_lines
            .saturating_add(self.lines.len() as u64)
            .saturating_add(2);
        let next_bytes = self
            .bytes
            .saturating_add(self.file_bytes)
            .saturating_add(line_bytes)
            .saturating_add(marker_bytes);
        if next_lines > self.limits.max_lines || next_bytes > self.limits.max_bytes {
            self.lines.push(marker);
            self.bytes = self.bytes.saturating_add(marker_bytes);
            self.stopped = true;
            return;
        }
        self.lines.push(line);
        self.bytes = self.bytes.saturating_add(line_bytes);
        self.next_seq = self.next_seq.saturating_add(1);
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Append complete JSONL batches under an exclusive cooperating-process
    /// lock. Recheck bounds under that same lock to include concurrent writers.
    pub(crate) fn write_file(&mut self) -> std::io::Result<()> {
        if self.lines.is_empty() {
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&self.path)?;
        file.lock()?;
        let mut bounds = inspect_bounds(&mut file, self.limits)?;
        let marker = marker_line();
        let mut batch = String::new();
        for line in &self.lines {
            if bounds.stopped {
                break;
            }
            let at_limit = line == &marker
                || bounds.lines.saturating_add(2) > self.limits.max_lines
                || bounds
                    .bytes
                    .saturating_add(bytes_of(line))
                    .saturating_add(bytes_of(&marker))
                    > self.limits.max_bytes;
            let next = if at_limit { &marker } else { line };
            if bounds.lines.saturating_add(1) <= self.limits.max_lines
                && bounds.bytes.saturating_add(bytes_of(next)) <= self.limits.max_bytes
            {
                batch.push_str(next);
                batch.push('\n');
                bounds.lines += 1;
                bounds.bytes += bytes_of(next);
            }
            bounds.stopped = at_limit;
        }
        file.write_all(batch.as_bytes())?;
        self.file_lines = bounds.lines;
        self.file_bytes = bounds.bytes;
        self.stopped = bounds.stopped;
        self.lines.clear();
        self.bytes = 0;
        Ok(()) // dropping the file releases its lock, including on error
    }
}

#[derive(Default)]
struct TraceBounds {
    lines: u64,
    bytes: u64,
    stopped: bool,
}

/// No JSON parsing or use of visit data: only newline count, byte length and
/// an exact terminal-marker comparison. Scans are bounded by the trace cap.
fn inspect_bounds(file: &mut std::fs::File, limits: TraceLimits) -> std::io::Result<TraceBounds> {
    let bytes = file.metadata()?.len();
    if bytes >= limits.max_bytes {
        return Ok(TraceBounds {
            bytes,
            lines: 0,
            stopped: true,
        });
    }
    let marker = marker_line();
    let mut tail = Vec::new();
    let mut buffer = [0_u8; 8192];
    let mut lines = 0_u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        lines += buffer[..count]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count() as u64;
        tail.extend_from_slice(&buffer[..count]);
        if tail.len() > marker.len() + 2 {
            tail.drain(..tail.len() - marker.len() - 2);
        }
    }
    let last = tail.strip_suffix(b"\n").unwrap_or(&tail);
    let terminal = last == marker.as_bytes()
        || (last.ends_with(marker.as_bytes())
            && last.get(last.len() - marker.len() - 1) == Some(&b'\n'));
    Ok(TraceBounds {
        lines,
        bytes,
        stopped: terminal || lines >= limits.max_lines,
    })
}

fn bytes_of(line: &str) -> u64 {
    u64::try_from(line.len())
        .unwrap_or(u64::MAX)
        .saturating_add(1)
}

fn marker_line() -> String {
    recorded_gate()
        .ok()
        .map(|gate| gate.trace.final_marker_line)
        .unwrap_or_else(|| r#"{"v":1,"end":"limit"}"#.to_owned())
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            control if control.is_control() => {
                out.push_str(&format!("\\u{:04x}", u32::from(control)));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// `QUICKTHORN_SUGGESTIONS_TRACE`, or the gate's env name when the record loads.
/// Empty and whitespace-only values are unset.
pub fn trace_path_from_env() -> Option<PathBuf> {
    let name = recorded_gate()
        .ok()
        .map(|gate| gate.trace.env)
        .unwrap_or_else(|| "QUICKTHORN_SUGGESTIONS_TRACE".to_owned());
    trace_path_from_value(std::env::var(name).ok().as_deref())
}

/// The same rule as [`trace_path_from_env`] for a value the caller already read.
pub fn trace_path_from_value(value: Option<&str>) -> Option<PathBuf> {
    let value = value?.trim();
    if value.is_empty() {
        None
    } else {
        Some(PathBuf::from(value))
    }
}

/// Format a UTC day number as `YYYY-MM-DD`. Unknown days become `0000-00-00`.
pub(crate) fn format_trace_day(day: i64) -> String {
    match SuggestionDay::from_utc_day(day) {
        Some(date) => format!("{:04}-{:02}-{:02}", date.year, date.month, date.day),
        None => "0000-00-00".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(lines: u64) -> TraceLimits {
        TraceLimits {
            max_lines: lines,
            max_bytes: 1_000_000,
        }
    }
    fn push(log: &mut TraceLog, path: &str) {
        log.push("2026-11-04", 1, VisitOrigin::Jump, false, path);
    }
    fn lines(path: &std::path::Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn trace_append_fresh_sessions_preserve_lines_and_have_distinct_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let mut first = TraceLog::open(path.clone(), limits(100));
        push(&mut first, "/first");
        first.write_file().unwrap();
        first.write_file().unwrap(); // a second flush cannot duplicate records
        let mut second = TraceLog::open(path.clone(), limits(100));
        push(&mut second, "/second");
        second.write_file().unwrap();
        let rows = lines(&path);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["path"], "/first");
        assert_eq!(rows[1]["path"], "/second");
        assert_ne!(rows[0]["session"], rows[1]["session"]);
    }

    #[test]
    fn trace_append_terminal_marker_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let before = format!("{}\n", marker_line());
        std::fs::write(&path, &before).unwrap();
        let mut log = TraceLog::open(path.clone(), limits(100));
        push(&mut log, "/later");
        log.write_file().unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), before);
    }

    #[test]
    fn trace_append_line_bound_is_file_wide_across_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let mut first = TraceLog::open(path.clone(), limits(3));
        let mut second = TraceLog::open(path.clone(), limits(3)); // opens before the first flush
        push(&mut first, "/first");
        first.write_file().unwrap();
        for name in ["/second", "/third", "/fourth"] {
            push(&mut second, name);
        }
        second.write_file().unwrap();
        let rows = lines(&path);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["path"], "/first");
        assert_eq!(rows[1]["path"], "/second");
        assert_eq!(rows[2]["end"], "limit");
    }

    #[test]
    fn trace_append_byte_bound_is_file_wide_and_preexisting_bounds_stop_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let cap = TraceLimits {
            max_lines: 100,
            max_bytes: 220,
        };
        let mut first = TraceLog::open(path.clone(), cap);
        push(&mut first, "/first");
        first.write_file().unwrap();
        let mut second = TraceLog::open(path.clone(), cap);
        push(&mut second, "/second");
        second.write_file().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.len() <= cap.max_bytes as usize);
        let rows = lines(&path);
        assert_eq!(rows[0]["path"], "/first");
        assert_eq!(rows.last().unwrap()["end"], "limit");
        // Even an existing file exactly at a bound without a marker is untouched.
        let before = b"first\nsecond\n";
        std::fs::write(&path, before).unwrap();
        let mut capped = TraceLog::open(path.clone(), limits(2));
        push(&mut capped, "/later");
        capped.write_file().unwrap();
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn trace_append_concurrent_writers_keep_whole_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            for writer in 0..2 {
                let path = path.clone();
                let barrier = barrier.clone();
                scope.spawn(move || {
                    let mut log = TraceLog::open(path, limits(1000));
                    barrier.wait();
                    for i in 0..50 {
                        push(&mut log, &format!("/{writer}/{i}/{}", "x".repeat(1000)));
                        log.write_file().unwrap();
                    }
                });
            }
        });
        let rows = lines(&path); // parsing every line catches interleaved fragments
        assert_eq!(rows.len(), 100);
        let sessions: std::collections::HashSet<_> = rows
            .iter()
            .map(|row| row["session"].as_u64().unwrap())
            .collect();
        assert_eq!(sessions.len(), 2);
        assert_eq!(
            rows.iter()
                .filter(|row| row["path"].as_str().unwrap().starts_with("/0/"))
                .count(),
            50
        );
    }
}
