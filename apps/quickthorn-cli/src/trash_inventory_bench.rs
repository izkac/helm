//! `quickthorn-cli bench trash-inventory` (Task 4.5):
//! opens, sorts, filters, and pages a 150,000-item deterministic FakeTrash
//! inventory through a real `Workspace`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, PaneSide, Query, QueryResult, TrashOpenArgs, TrashSort, TrashSortField,
    DEFAULT_TRASH_WINDOW_LEN, MAX_TRASH_RETAINED_ROWS,
};
use quickthorn_core::{handle_command, handle_query, Workspace};
use quickthorn_testkit::{FakeVfs, TrashFixture};
use quickthorn_vfs::{MountTable, VPath};
use serde::Serialize;

use super::{describe_api_error, CliError, DispatchContext};

#[derive(Debug, Serialize)]
pub struct TrashInventoryBenchReport {
    pub seeded_items: usize,
    pub seed: u64,
    pub retained_rows: u64,
    pub total_seen: u64,
    pub truncated: bool,
    pub seed_ms: f64,
    pub open_and_enumerate_ms: f64,
    pub sort_name_ms: f64,
    pub sort_size_ms: f64,
    pub sort_deleted_at_ms: f64,
    pub page_first_ms: f64,
    pub page_middle_ms: f64,
    pub page_tail_ms: f64,
    pub filter_ms: f64,
    pub filter_matches: u64,
}

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

pub fn run(items: usize, seed: u64, json: bool) -> Result<(), CliError> {
    let report = measure(items, seed)?;
    if json {
        let rendered =
            serde_json::to_string_pretty(&report).map_err(|e| CliError::Msg(e.to_string()))?;
        println!("{rendered}");
    } else {
        println!(
            "trash-inventory bench (seeded={}, seed={}, retained={}, total_seen={}, truncated={})",
            report.seeded_items,
            report.seed,
            report.retained_rows,
            report.total_seen,
            report.truncated
        );
        println!("  seed fixture:          {:8.2} ms", report.seed_ms);
        println!(
            "  open + enumerate:      {:8.2} ms",
            report.open_and_enumerate_ms
        );
        println!("  sort by name (asc):    {:8.2} ms", report.sort_name_ms);
        println!("  sort by size (desc):   {:8.2} ms", report.sort_size_ms);
        println!(
            "  sort by deleted_at:    {:8.2} ms",
            report.sort_deleted_at_ms
        );
        println!("  page first (64 rows):  {:8.2} ms", report.page_first_ms);
        println!("  page middle (64 rows): {:8.2} ms", report.page_middle_ms);
        println!("  page tail (64 rows):   {:8.2} ms", report.page_tail_ms);
        println!(
            "  filter (dir_07, {}): {:8.2} ms",
            report.filter_matches, report.filter_ms
        );
    }
    Ok(())
}

pub fn measure(items: usize, seed: u64) -> Result<TrashInventoryBenchReport, CliError> {
    let seed_start = Instant::now();
    let built = TrashFixture::stress(items, seed).build();
    let seed_ms = elapsed_ms(seed_start);

    let vfs = FakeVfs::builder().dir("/left").dir("/right").build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(vfs));
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").map_err(|e| CliError::Msg(e.to_string()))?,
        VPath::parse("/right").map_err(|e| CliError::Msg(e.to_string()))?,
    )
    .map_err(CliError::Core)?;
    ws.set_trash(built.trash.clone());
    let ctx = DispatchContext::new()?;

    let open_start = Instant::now();
    handle_command(
        &mut ws,
        &ctx.registry,
        Command::Execute {
            id: "trash.open".into(),
            args: serde_json::to_value(TrashOpenArgs {
                pane: Some(PaneSide::Left),
            })
            .map_err(|e| CliError::Msg(e.to_string()))?,
            binding_chord: None,
        },
    )
    .map_err(|e| CliError::Msg(describe_api_error(&e)))?;
    let tab = ws.column(PaneSide::Left).active().id();
    let ready = ws
        .wait_trash_ready(tab, Duration::from_secs(60))
        .map_err(CliError::Core)?;
    if !ready {
        return Err(CliError::Msg(
            "trash-inventory bench timed out waiting for enumeration".into(),
        ));
    }
    let open_and_enumerate_ms = elapsed_ms(open_start);

    let page_first_start = Instant::now();
    let first_win = query_page(&mut ws, &ctx, tab, 0, DEFAULT_TRASH_WINDOW_LEN)?;
    let page_first_ms = elapsed_ms(page_first_start);

    let expected_retained = items.min(MAX_TRASH_RETAINED_ROWS) as u64;
    if first_win.total != expected_retained {
        return Err(CliError::Msg(format!(
            "expected {expected_retained} retained rows, got {}",
            first_win.total
        )));
    }

    let sort_name_start = Instant::now();
    handle_command(
        &mut ws,
        &ctx.registry,
        Command::SetTrashSort {
            pane: PaneSide::Left,
            tab,
            sort: TrashSort {
                field: TrashSortField::Name,
                descending: false,
            },
        },
    )
    .map_err(|e| CliError::Msg(describe_api_error(&e)))?;
    let sort_name_ms = elapsed_ms(sort_name_start);

    let sort_size_start = Instant::now();
    handle_command(
        &mut ws,
        &ctx.registry,
        Command::SetTrashSort {
            pane: PaneSide::Left,
            tab,
            sort: TrashSort {
                field: TrashSortField::Size,
                descending: true,
            },
        },
    )
    .map_err(|e| CliError::Msg(describe_api_error(&e)))?;
    let sort_size_ms = elapsed_ms(sort_size_start);

    let sort_deleted_start = Instant::now();
    handle_command(
        &mut ws,
        &ctx.registry,
        Command::SetTrashSort {
            pane: PaneSide::Left,
            tab,
            sort: TrashSort::default(),
        },
    )
    .map_err(|e| CliError::Msg(describe_api_error(&e)))?;
    let sort_deleted_at_ms = elapsed_ms(sort_deleted_start);

    let mid_offset = first_win.total / 2;
    let page_mid_start = Instant::now();
    let _ = query_page(&mut ws, &ctx, tab, mid_offset, DEFAULT_TRASH_WINDOW_LEN)?;
    let page_middle_ms = elapsed_ms(page_mid_start);

    let tail_offset = first_win
        .total
        .saturating_sub(u64::from(DEFAULT_TRASH_WINDOW_LEN));
    let page_tail_start = Instant::now();
    let _ = query_page(&mut ws, &ctx, tab, tail_offset, DEFAULT_TRASH_WINDOW_LEN)?;
    let page_tail_ms = elapsed_ms(page_tail_start);

    let filter_start = Instant::now();
    handle_command(
        &mut ws,
        &ctx.registry,
        Command::SetTrashFilter {
            pane: PaneSide::Left,
            tab,
            filter: "dir_07".into(),
        },
    )
    .map_err(|e| CliError::Msg(describe_api_error(&e)))?;
    let filtered = query_page(&mut ws, &ctx, tab, 0, DEFAULT_TRASH_WINDOW_LEN)?;
    let filter_ms = elapsed_ms(filter_start);

    Ok(TrashInventoryBenchReport {
        seeded_items: items,
        seed,
        retained_rows: first_win.total,
        total_seen: first_win.total_seen,
        truncated: first_win.truncated,
        seed_ms,
        open_and_enumerate_ms,
        sort_name_ms,
        sort_size_ms,
        sort_deleted_at_ms,
        page_first_ms,
        page_middle_ms,
        page_tail_ms,
        filter_ms,
        filter_matches: filtered.filtered_total,
    })
}

fn query_page(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    tab: quickthorn_api::TabId,
    offset: u64,
    len: u32,
) -> Result<quickthorn_api::TrashWindow, CliError> {
    match handle_query(
        Some(ws),
        &ctx.registry,
        &ctx.keymap,
        Query::TrashWindow {
            pane: PaneSide::Left,
            tab,
            offset,
            len,
            sort: None,
            filter: None,
        },
    )
    .map_err(|e| CliError::Msg(describe_api_error(&e)))?
    {
        QueryResult::TrashWindow(win) => Ok(win),
        other => Err(CliError::Msg(format!(
            "unexpected TrashWindow query result: {other:?}"
        ))),
    }
}
