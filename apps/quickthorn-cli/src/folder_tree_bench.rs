//! `quickthorn-cli bench --folder-tree`: measure a wide expand, a deep reveal,
//! and the pane listing with and without a shared tree.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, FolderTreeLayout, FolderTreeNodeKind, FolderTreeResult, FolderTreeView, PaneSide,
    Query, QueryResult,
};
use quickthorn_core::{handle_command, handle_query, Workspace};
use quickthorn_vfs::{LocalProvider, MountTable, VPath};

use super::{
    describe_api_error, wait_folder_tree, wait_workspace_ready, CliError, DispatchContext,
};

const DEFAULT_FILES: usize = 100_000;
const DEFAULT_FOLDERS: usize = 2_000;
const DEFAULT_DEPTH: usize = 12;
const WINDOW_ROWS: usize = 256;

struct PaneSample {
    elapsed: Duration,
    entries: usize,
}

struct Report {
    pane_off: PaneSample,
    pane_shared: PaneSample,
    expand: Duration,
    expanded_children: usize,
    retained_nodes: usize,
    window: Duration,
    window_rows: usize,
    reveal: Duration,
    revealed_depth: usize,
}

fn open_workspace(
    root: &Path,
    ctx: &DispatchContext,
    layout: FolderTreeLayout,
) -> Result<Workspace, CliError> {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(LocalProvider::new(root.to_path_buf())),
    );
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root())?;
    ws.set_folder_tree_layout(layout);
    wait_workspace_ready(&mut ws, ctx)?;
    wait_folder_tree(&mut ws)?;
    Ok(ws)
}

fn open_wide(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    wide: &VPath,
) -> Result<PaneSample, CliError> {
    let start = Instant::now();
    ws.navigate(PaneSide::Left, wide.clone())?;
    wait_workspace_ready(ws, ctx)?;
    let elapsed = start.elapsed();
    let entries = ws.column(PaneSide::Left).active().file()?.session().len();
    Ok(PaneSample { elapsed, entries })
}

fn tree_window(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    offset: usize,
    len: usize,
) -> Result<FolderTreeResult, CliError> {
    let result = handle_query(
        Some(ws),
        &ctx.registry,
        &ctx.keymap,
        Query::FolderTree {
            view: FolderTreeView::Shared,
            offset,
            len,
        },
    )
    .map_err(|error| CliError::Msg(describe_api_error(&error)))?;
    let QueryResult::FolderTree(window) = result else {
        return Err(CliError::Msg(
            "folder-tree bench: expected a tree window".into(),
        ));
    };
    Ok(window)
}

fn measure_with_sizes(files: usize, folders: usize, depth: usize) -> Result<Report, CliError> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path();
    let wide_dir = root.join("a");
    fs::create_dir(&wide_dir)?;
    for index in 0..files {
        fs::File::create(wide_dir.join(format!("f{index:06}")))?;
    }
    for index in 0..folders {
        fs::create_dir(wide_dir.join(format!("d{index:06}")))?;
    }
    let mut deep_dir = root.to_path_buf();
    for _ in 0..depth {
        deep_dir.push("d");
        fs::create_dir(&deep_dir)?;
    }
    let wide = VPath::parse("/a").map_err(|error| CliError::Msg(error.to_string()))?;
    let deep =
        VPath::parse(&"/d".repeat(depth)).map_err(|error| CliError::Msg(error.to_string()))?;
    let ctx = DispatchContext::new()?;

    // Prime the file-system cache through the same pane path as both samples.
    let mut warm = open_workspace(root, &ctx, FolderTreeLayout::Off)?;
    open_wide(&mut warm, &ctx, &wide)?;
    drop(warm);

    let mut off = open_workspace(root, &ctx, FolderTreeLayout::Off)?;
    let pane_off = open_wide(&mut off, &ctx, &wide)?;
    drop(off);
    let mut shared = open_workspace(root, &ctx, FolderTreeLayout::Shared)?;
    let pane_shared = open_wide(&mut shared, &ctx, &wide)?;
    if pane_off.entries != files + folders || pane_shared.entries != pane_off.entries {
        return Err(CliError::Msg(format!(
            "folder-tree bench: expected {} pane entries, got {} with tree off and {} with shared tree",
            files + folders, pane_off.entries, pane_shared.entries
        )));
    }
    wait_folder_tree(&mut shared)?;
    let before = tree_window(&mut shared, &ctx, 0, 0)?;

    let expand_started = Instant::now();
    handle_command(
        &mut shared,
        &ctx.registry,
        Command::Execute {
            id: "tree.expand".into(),
            args: serde_json::json!({"view": "shared", "path": wide.display()}),
            binding_chord: None,
        },
    )
    .map_err(|error| CliError::Msg(describe_api_error(&error)))?;
    wait_folder_tree(&mut shared)?;
    let expand = expand_started.elapsed();

    let window_started = Instant::now();
    let expanded = tree_window(&mut shared, &ctx, 0, WINDOW_ROWS)?;
    let window = window_started.elapsed();
    let window_rows = expanded.rows.len();
    let expanded_children = expanded.total.saturating_sub(before.total);
    let retained_nodes = shared
        .folder_tree_mut()
        .map_or(0, |tree| tree.retained_nodes());
    // The loaded root and wide node each count once, in addition to their kept child rows.
    let expected_retained = 2 + 2 + folders;
    if expanded_children != folders || retained_nodes != expected_retained {
        return Err(CliError::Msg(format!(
            "folder-tree bench: expected {folders} expanded children and {expected_retained} retained nodes, got {expanded_children} and {retained_nodes}"
        )));
    }
    let wide_path = wide.display();
    if expanded.followed_pane != PaneSide::Left
        || !expanded
            .rows
            .iter()
            .any(|row| row.path.as_str() == wide_path && row.is_followed && row.is_expanded)
    {
        return Err(CliError::Msg(
            "folder-tree bench: expanded folder is not the followed pane path".into(),
        ));
    }
    let mut offset = 0;
    let total = expanded.total;
    let mut page = expanded;
    loop {
        if page.total != total
            || page.rows.len() != (total - offset).min(WINDOW_ROWS)
            || page
                .rows
                .iter()
                .any(|row| row.kind != FolderTreeNodeKind::Folder)
        {
            return Err(CliError::Msg(
                "folder-tree bench: expected complete windows of folders".into(),
            ));
        }
        offset += page.rows.len();
        if offset == total {
            break;
        }
        page = tree_window(&mut shared, &ctx, offset, WINDOW_ROWS)?;
    }

    let reveal_started = Instant::now();
    shared.navigate(PaneSide::Left, deep.clone())?;
    wait_folder_tree(&mut shared)?;
    let reveal = reveal_started.elapsed();
    let cursor = tree_window(&mut shared, &ctx, 0, 0)?
        .cursor_index
        .ok_or_else(|| CliError::Msg("folder-tree bench: revealed cursor is missing".into()))?;
    let revealed = tree_window(&mut shared, &ctx, cursor, 1)?;
    let row = revealed
        .rows
        .first()
        .filter(|row| {
            row.path.as_str() == deep.display()
                && row.is_followed
                && row.has_cursor
                && row.depth == depth
        })
        .ok_or_else(|| CliError::Msg("folder-tree bench: deep path was not revealed".into()))?;

    Ok(Report {
        pane_off,
        pane_shared,
        expand,
        expanded_children,
        retained_nodes,
        window,
        window_rows,
        reveal,
        revealed_depth: row.depth,
    })
}

pub(crate) fn run() -> Result<(), CliError> {
    if cfg!(debug_assertions) {
        eprintln!("note: use a release build for folder-tree benchmark timings");
    }
    let report = measure_with_sizes(DEFAULT_FILES, DEFAULT_FOLDERS, DEFAULT_DEPTH)?;
    let ms = |duration: Duration| duration.as_secs_f64() * 1_000.0;
    println!(
        "folder-tree expand ({DEFAULT_FILES} files, {DEFAULT_FOLDERS} subfolders): {:.3} ms, children={}, retained_nodes={}",
        ms(report.expand), report.expanded_children, report.retained_nodes,
    );
    println!(
        "folder-tree window ({} rows): {:.3} ms",
        report.window_rows,
        ms(report.window)
    );
    println!(
        "folder-tree reveal ({} levels): {:.3} ms",
        report.revealed_depth,
        ms(report.reveal)
    );
    for (layout, pane) in [("off", report.pane_off), ("shared", report.pane_shared)] {
        println!(
            "folder-tree pane ({layout}): {:.3} ms, entries={}",
            ms(pane.elapsed),
            pane.entries
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn folder_tree_bench_preserves_pane_landing_and_retains_only_folders() {
        let files = 19;
        let folders = 7;
        let depth = 4;
        let report = super::measure_with_sizes(files, folders, depth).expect("folder tree bench");

        assert_eq!(report.pane_off.entries, files + folders);
        assert_eq!(report.pane_shared.entries, report.pane_off.entries);
        assert_eq!(report.expanded_children, folders);
        // Loaded root and wide nodes, root's two child rows, and wide's children.
        assert_eq!(report.retained_nodes, 2 + 2 + folders);
        assert_eq!(report.window_rows, 3 + folders);
        assert_eq!(report.revealed_depth, depth);
    }
}
