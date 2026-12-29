//! `quickthorn-cli bench --space-usage`: measure space-usage scan time and peak
//! retained records on a wide (10 000 subfolders) and a deep (1 deep branch)
//! local tree, verifying exact totals and that the retained record limit holds.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, Query, QueryResult, UsageRunState};
use quickthorn_core::{handle_command, handle_query, Workspace};
use quickthorn_vfs::{LocalProvider, MountTable, VPath};

use super::{describe_api_error, CliError, DispatchContext};

pub(crate) const DEFAULT_WIDE_DIRS: usize = 10_000;
/// 80 single-character segments (`d/d/...`) keep every path safely below
/// Windows' 260-character legacy `MAX_PATH` under typical temp directories.
pub(crate) const DEFAULT_DEEP_DEPTH: usize = 80;
const FILE_BYTES: usize = 64;
const SETTLE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub(crate) struct WideBenchSample {
    pub(crate) dir_count: usize,
    pub(crate) scan_ms: f64,
    pub(crate) peak_records: usize,
    pub(crate) record_limit: usize,
    pub(crate) total_bytes: u64,
    pub(crate) detail_retained: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct DeepBenchSample {
    pub(crate) depth: usize,
    pub(crate) scan_ms: f64,
    pub(crate) peak_records: usize,
    pub(crate) record_limit: usize,
    pub(crate) total_bytes: u64,
    pub(crate) detail_retained: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SpaceUsageBenchReport {
    pub(crate) wide: WideBenchSample,
    pub(crate) deep: DeepBenchSample,
}

fn wait_listing_complete(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    tab: quickthorn_api::TabId,
) -> Result<(), CliError> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let QueryResult::Window(w) = handle_query(
            Some(ws),
            &ctx.registry,
            &ctx.keymap,
            Query::ListWindow {
                tab,
                offset: 0,
                len: 1,
            },
        )
        .map_err(|e| {
            CliError::Msg(format!(
                "bench list window failed: {}",
                describe_api_error(&e)
            ))
        })? {
            if w.complete {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(CliError::Msg(
        "space-usage bench: initial listing did not settle".into(),
    ))
}

fn run_one_scan(
    root: &std::path::Path,
    expected_bytes: u64,
) -> Result<(f64, usize, usize, u64, bool), CliError> {
    let ctx = DispatchContext::new()?;
    let provider = Arc::new(LocalProvider::new(root.to_path_buf()));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root())
        .map_err(|e| CliError::Msg(format!("space-usage bench open failed: {e}")))?;

    let QueryResult::Workspace(snap) =
        handle_query(Some(&mut ws), &ctx.registry, &ctx.keymap, Query::Workspace).map_err(|e| {
            CliError::Msg(format!(
                "space-usage bench workspace query failed: {}",
                describe_api_error(&e)
            ))
        })?
    else {
        return Err(CliError::Msg(
            "space-usage bench: unexpected workspace query result".into(),
        ));
    };
    let tab = snap.left.active_tab;
    wait_listing_complete(&mut ws, &ctx, tab)?;

    let started = Instant::now();
    handle_command(
        &mut ws,
        &ctx.registry,
        Command::Execute {
            id: "select.calculate_all_dir_sizes".into(),
            args: serde_json::Value::Null,
            binding_chord: None,
        },
    )
    .map_err(|e| {
        CliError::Msg(format!(
            "space-usage bench execute failed: {}",
            describe_api_error(&e)
        ))
    })?;
    if !ws.wait_usage_settled(SETTLE_TIMEOUT) {
        return Err(CliError::Msg(
            "space-usage bench: scan did not settle within timeout".into(),
        ));
    }
    let scan_ms = started.elapsed().as_secs_f64() * 1_000.0;

    let (peak_records, record_limit) = ws
        .usage_record_stats()
        .ok_or_else(|| CliError::Msg("space-usage bench: scan missing after settle".into()))?;
    if peak_records > record_limit {
        return Err(CliError::Msg(format!(
            "space-usage bench: retained records {peak_records} exceeded limit {record_limit}"
        )));
    }

    let QueryResult::Window(window) = handle_query(
        Some(&mut ws),
        &ctx.registry,
        &ctx.keymap,
        Query::ListWindow {
            tab,
            offset: 0,
            len: 5,
        },
    )
    .map_err(|e| {
        CliError::Msg(format!(
            "space-usage bench window query failed: {}",
            describe_api_error(&e)
        ))
    })?
    else {
        return Err(CliError::Msg(
            "space-usage bench: unexpected window query result".into(),
        ));
    };
    let usage = window.usage.ok_or_else(|| {
        CliError::Msg("space-usage bench: window missing usage decoration".into())
    })?;
    if usage.scan != UsageRunState::Finished {
        return Err(CliError::Msg(format!(
            "space-usage bench: expected Finished scan state, got {:?}",
            usage.scan
        )));
    }
    if usage.folder.bytes != expected_bytes {
        return Err(CliError::Msg(format!(
            "space-usage bench: expected {expected_bytes} bytes, got {}",
            usage.folder.bytes
        )));
    }
    Ok((
        scan_ms,
        peak_records,
        record_limit,
        usage.folder.bytes,
        usage.detail_retained,
    ))
}

pub(crate) fn measure_with_sizes(
    wide_dirs: usize,
    deep_depth: usize,
) -> Result<SpaceUsageBenchReport, CliError> {
    let payload = [b'x'; FILE_BYTES];

    // 1. Wide tree: `wide_dirs` direct subfolders, each containing one 64-byte file.
    let wide_tmp = tempfile::tempdir()?;
    for idx in 0..wide_dirs {
        let dir = wide_tmp.path().join(format!("d{idx:05}"));
        fs::create_dir(&dir)?;
        fs::write(dir.join("f"), payload)?;
    }
    let expected_wide = (wide_dirs as u64) * (FILE_BYTES as u64);
    let (wide_ms, wide_records, wide_limit, wide_bytes, wide_retained) =
        run_one_scan(wide_tmp.path(), expected_wide)?;
    drop(wide_tmp);

    // 2. Deep tree: one single branch `deep_depth` folders deep, one 64-byte file per level.
    let deep_tmp = tempfile::tempdir()?;
    let mut cursor = deep_tmp.path().to_path_buf();
    for _ in 0..deep_depth {
        cursor = cursor.join("d");
        fs::create_dir(&cursor)?;
        fs::write(cursor.join("f"), payload)?;
    }
    let expected_deep = (deep_depth as u64) * (FILE_BYTES as u64);
    let (deep_ms, deep_records, deep_limit, deep_bytes, deep_retained) =
        run_one_scan(deep_tmp.path(), expected_deep)?;
    drop(deep_tmp);

    Ok(SpaceUsageBenchReport {
        wide: WideBenchSample {
            dir_count: wide_dirs,
            scan_ms: wide_ms,
            peak_records: wide_records,
            record_limit: wide_limit,
            total_bytes: wide_bytes,
            detail_retained: wide_retained,
        },
        deep: DeepBenchSample {
            depth: deep_depth,
            scan_ms: deep_ms,
            peak_records: deep_records,
            record_limit: deep_limit,
            total_bytes: deep_bytes,
            detail_retained: deep_retained,
        },
    })
}

pub(crate) fn run() -> Result<(), CliError> {
    let report = measure_with_sizes(DEFAULT_WIDE_DIRS, DEFAULT_DEEP_DEPTH)?;
    println!(
        "space-usage wide ({} subfolders): {:.3} ms, peak_records={} / {}, total_bytes={}, detail_retained={} OK",
        report.wide.dir_count,
        report.wide.scan_ms,
        report.wide.peak_records,
        report.wide.record_limit,
        report.wide.total_bytes,
        report.wide.detail_retained,
    );
    println!(
        "space-usage deep ({} levels): {:.3} ms, peak_records={} / {}, total_bytes={}, detail_retained={} OK",
        report.deep.depth,
        report.deep.scan_ms,
        report.deep.peak_records,
        report.deep.record_limit,
        report.deep.total_bytes,
        report.deep.detail_retained,
    );
    Ok(())
}
