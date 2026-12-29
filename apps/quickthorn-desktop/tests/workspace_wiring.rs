//! The shell's workspace wiring, driven the way the bridge drives it.
//!
//! These go through [`ShellState`]'s accessors — the exact path
//! `bridge::dispatch_command` and `bridge::run_query` take — rather than
//! through the `#[tauri::command]` functions themselves, which need a running
//! Tauri application to supply their `State`. What is being verified is that
//! the shell routes commands and reads snapshots correctly; the bridge's own
//! thinness is guarded structurally in `bridge.rs`.
//!
//! Everything asserted here is *core's* behaviour, and that is the point: the
//! shell must not have opinions about which pane is active or which tab a
//! command lands on. A test that passed because the shell tracked its own
//! active pane would be testing the wrong subject — so each test drives a
//! command and then re-reads the snapshot, exactly as the UI does.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, PaneSide, Query, QueryResult, TabId, WindowResult, WorkspaceSnapshot,
};
use quickthorn_desktop::ShellState;
use tempfile::TempDir;

use crate::support;

/// A workspace over a temp tree with a few directories to navigate into.
fn shell() -> (support::IsolatedShell, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["alpha", "beta", "gamma"] {
        std::fs::create_dir(dir.path().join(name)).expect("mkdir");
        std::fs::write(dir.path().join(name).join("inside.txt"), b"x").expect("write");
    }
    std::fs::write(dir.path().join("root.txt"), b"root").expect("write");
    let state = support::open_isolated(dir.path());
    (state, dir)
}

fn snapshot(state: &ShellState) -> WorkspaceSnapshot {
    let result = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("workspace query")
    });
    match result {
        QueryResult::Workspace(ws) => ws,
        other => panic!("expected a workspace snapshot, got {other:?}"),
    }
}

/// Block until the active tab has finished enumerating.
///
/// Enumeration is asynchronous: `Workspace::new` returns before the listing
/// has landed, and a cursor command issued against an empty view moves
/// nothing. Without this, `cursor.down` + `nav.enter` is a race — it passed
/// eight consecutive runs before failing, which is the worst possible
/// failure rate because it reads as "solid" until it does not.
///
/// Bounded retry-poll on `WindowResult::complete`, not a sleep: a fixed sleep
/// either flakes on a loaded machine or wastes time on a fast one
/// (`AGENTS.md` — assert work, not wall-clock). The deadline bounds a
/// failure; a passing run leaves as soon as the listing is complete.
fn wait_for_listing(state: &ShellState) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let ws = snapshot(state);
        let pane = active_pane(&ws);
        let result = state.with_workspace(|w, reg, km| {
            quickthorn_core::handle_query(
                Some(w),
                reg,
                km,
                Query::ListWindow {
                    tab: pane.active_tab,
                    offset: 0,
                    len: 1,
                },
            )
            .expect("list window")
        });
        if let QueryResult::Window(window) = result {
            if window.complete && window.total > 0 {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the active tab never finished enumerating within 30s");
}

/// Run a registered command by id — what a keystroke turns into.
fn execute(state: &ShellState, id: &str) {
    let command = Command::Execute {
        binding_chord: None,
        id: id.to_owned(),
        args: serde_json::Value::Null,
    };
    state
        .with_workspace_mut(command, |ws, reg, command| {
            quickthorn_core::handle_command(ws, reg, command)
        })
        .unwrap_or_else(|err| panic!("{id} must dispatch: {err:?}"));
}

/// Run an argument-bearing registered command through the bridge's exact
/// mutable workspace path. Keep this separate from [`execute`] so tests for
/// ordinary commands continue proving that their wire arguments are null.
fn execute_with_args(state: &ShellState, id: &str, args: serde_json::Value) {
    let command = Command::Execute {
        binding_chord: None,
        id: id.to_owned(),
        args,
    };
    state
        .with_workspace_mut(command, |ws, reg, command| {
            quickthorn_core::handle_command(ws, reg, command)
        })
        .unwrap_or_else(|err| panic!("{id} with arguments must dispatch: {err:?}"));
}

fn list_window(state: &ShellState, tab: TabId) -> WindowResult {
    let result = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(
            Some(ws),
            reg,
            km,
            Query::ListWindow {
                tab,
                offset: 0,
                len: u32::MAX,
            },
        )
        .expect("list window query")
    });
    match result {
        QueryResult::Window(window) => window,
        other => panic!("expected a listing window, got {other:?}"),
    }
}

/// Return a snapshot only after every active-pane tab has a coherent listing.
///
/// A newly cloned tab enumerates asynchronously. Polling both completion and
/// total agreement keeps the snapshot and the later per-tab reads in the same
/// settled state without assuming how long enumeration takes.
fn settled_active_pane_snapshot(state: &ShellState) -> WorkspaceSnapshot {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let ws = snapshot(state);
        let settled = active_pane(&ws).tabs.iter().all(|tab| {
            let window = list_window(state, tab.tab);
            window.complete && Some(window.total) == tab.total
        });
        if settled {
            return ws;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the active pane's tabs never reached coherent listings within 30s");
}

/// A File route's path. The typed snapshot makes `path` optional because
/// catalogue routes have none; every tab these tests open is a File route, so
/// a missing path is a fixture failure, not a case to handle.
fn file_path(tab: &quickthorn_api::TabSnapshot) -> &str {
    tab.path
        .as_ref()
        .expect("a file route reports its path")
        .as_str()
}

fn active_pane(ws: &WorkspaceSnapshot) -> &quickthorn_api::PaneSnapshot {
    match ws.active_side {
        PaneSide::Left => &ws.left,
        PaneSide::Right => &ws.right,
    }
}

fn active_path(ws: &WorkspaceSnapshot, side: PaneSide) -> String {
    let pane = match side {
        PaneSide::Left => &ws.left,
        PaneSide::Right => &ws.right,
    };
    pane.tabs
        .iter()
        .find(|tab| tab.tab == pane.active_tab)
        .map(|tab| file_path(tab).to_owned())
        .expect("the active tab is always present in its own tab strip")
}

// ------------------------------------------------------- the active pane ---

/// Both panes open, exactly one is active, and the shell reads which from
/// core rather than deciding.
#[test]
fn the_workspace_opens_with_two_panes_and_one_active_side() {
    let (state, _dir) = shell();
    let ws = snapshot(&state);

    assert_eq!(ws.left.side, PaneSide::Left);
    assert_eq!(ws.right.side, PaneSide::Right);
    assert!(!ws.left.tabs.is_empty() && !ws.right.tabs.is_empty());
    assert!(
        active_pane(&ws)
            .tabs
            .iter()
            .any(|tab| tab.tab == active_pane(&ws).active_tab),
        "the active pane's active tab must be one of its own"
    );
}

/// Task 4.3, first half: a navigation command lands on the active pane and
/// leaves the other alone.
#[test]
fn a_navigation_command_moves_only_the_active_pane() {
    let (state, _dir) = shell();
    let before = snapshot(&state);
    let started_on = before.active_side;
    let other = match started_on {
        PaneSide::Left => PaneSide::Right,
        PaneSide::Right => PaneSide::Left,
    };
    let other_before = active_path(&before, other);

    // Move the cursor onto a directory and enter it. The first `cursor.down`
    // from the top lands on the pinned parent entry (pane-parent-entry); the
    // second on the first content entry; dirs sort first, so it is a
    // directory.
    wait_for_listing(&state);
    execute(&state, "cursor.down");
    execute(&state, "cursor.down");
    execute(&state, "nav.enter");

    let after = snapshot(&state);
    assert_ne!(
        active_path(&after, started_on),
        active_path(&before, started_on),
        "the active pane must have navigated"
    );
    assert_eq!(
        active_path(&after, other),
        other_before,
        "the inactive pane must not have moved"
    );
}

/// Task 4.3, second half: switching panes retargets the same command.
#[test]
fn switching_panes_retargets_the_next_command() {
    let (state, _dir) = shell();
    let start = snapshot(&state);
    let first_side = start.active_side;

    execute(&state, "panel.switch");
    let switched = snapshot(&state);
    assert_ne!(
        switched.active_side, first_side,
        "panel.switch must move the active side"
    );

    // Now navigate: the pane that was inactive a moment ago is the one that
    // moves. If the shell had cached an active pane, this would move the
    // wrong one.
    let second_side = switched.active_side;
    let untouched_before = active_path(&switched, first_side);
    wait_for_listing(&state);
    // Past the pinned parent entry onto the first content directory.
    execute(&state, "cursor.down");
    execute(&state, "cursor.down");
    execute(&state, "nav.enter");

    let after = snapshot(&state);
    assert_ne!(
        active_path(&after, second_side),
        active_path(&switched, second_side),
        "the newly active pane must be the one that navigated"
    );
    assert_eq!(
        active_path(&after, first_side),
        untouched_before,
        "the pane switched away from must be untouched"
    );
}

/// Argument-bearing pointer selection stays a core concern: the desktop shell
/// forwards view indices and learns both cursor and selection from fresh
/// listing queries rather than retaining either locally.
#[test]
fn modifier_selection_round_trips_through_fresh_listing_queries() {
    let (state, _dir) = shell();
    wait_for_listing(&state);

    let ws = snapshot(&state);
    let tab = active_pane(&ws).active_tab;
    let initial = list_window(&state, tab);
    // The pinned parent entry is not markable; target content rows only.
    let mut visible = initial
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.is_parent)
        .map(|(index, row)| {
            (
                u64::try_from(index).expect("a bounded window index fits u64"),
                row.name.clone(),
            )
        });
    let toggle_target = visible.next().expect("fixture has a first visible row");
    let range_target = visible.next().expect("fixture has a second visible row");

    execute_with_args(
        &state,
        "select.toggle_at",
        serde_json::json!({ "index": toggle_target.0 }),
    );
    let toggled = list_window(&state, tab);
    let toggled_names: Vec<String> = toggled
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.clone())
        .collect();
    assert_eq!(toggled_names, vec![toggle_target.1.clone()]);
    assert_eq!(toggled.cursor_index, Some(toggle_target.0));

    execute_with_args(
        &state,
        "select.range_to",
        serde_json::json!({ "index": range_target.0, "additive": false }),
    );
    let ranged = list_window(&state, tab);
    let ranged_names: Vec<String> = ranged
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.clone())
        .collect();
    let expected_names = vec![toggle_target.1, range_target.1];
    assert_eq!(ranged_names, expected_names);
    assert_eq!(ranged.cursor_index, Some(range_target.0));
}

// -------------------------------------------------------------- the tabs ---

/// Direct activation forwards the opaque id from a fresh workspace snapshot.
/// Core owns the cross-pane lookup and atomically reports the new active side;
/// the sibling pane must remain byte-for-byte the same snapshot.
#[test]
fn opaque_tab_activation_switches_owning_pane_without_touching_its_sibling() {
    let (state, _dir) = shell();
    let before = snapshot(&state);
    let (target_side, target, sibling_before) = match before.active_side {
        PaneSide::Left => (
            PaneSide::Right,
            before.right.active_tab,
            before.left.clone(),
        ),
        PaneSide::Right => (PaneSide::Left, before.left.active_tab, before.right.clone()),
    };

    execute_with_args(
        &state,
        "tab.activate",
        serde_json::json!({ "tab": target.get() }),
    );

    let after = snapshot(&state);
    assert_eq!(after.active_side, target_side);
    assert_eq!(active_pane(&after).active_tab, target);
    let sibling_after = match target_side {
        PaneSide::Left => &after.right,
        PaneSide::Right => &after.left,
    };
    assert_eq!(sibling_after, &sibling_before);
}

/// Task 4.1: a pane's tabs are addressed by opaque id, and two tabs on the
/// same directory are distinct entities.
#[test]
fn a_new_tab_is_a_distinct_id_even_on_the_same_directory() {
    let (state, _dir) = shell();
    let before = snapshot(&state);
    let before_ids: Vec<u64> = active_pane(&before)
        .tabs
        .iter()
        .map(|t| t.tab.get())
        .collect();

    execute(&state, "tab.new");

    let after = snapshot(&state);
    let pane = active_pane(&after);
    let after_ids: Vec<u64> = pane.tabs.iter().map(|t| t.tab.get()).collect();

    assert_eq!(
        after_ids.len(),
        before_ids.len() + 1,
        "tab.new must add a tab to the active pane"
    );
    let fresh: Vec<u64> = after_ids
        .iter()
        .copied()
        .filter(|id| !before_ids.contains(id))
        .collect();
    assert_eq!(fresh.len(), 1, "exactly one new id");

    // Same directory, different identity — which is precisely why the API
    // addresses tabs by id and not by path (ADR-0010).
    let paths: Vec<String> = pane.tabs.iter().map(|t| file_path(t).to_owned()).collect();
    assert!(
        paths.windows(2).all(|w| w[0] == w[1]),
        "a fresh tab opens on the same directory: {paths:?}"
    );
}

/// Task 4.4: navigating one tab leaves its siblings where they were.
#[test]
fn navigating_one_tab_leaves_the_others_alone() {
    let (state, _dir) = shell();
    execute(&state, "tab.new");

    let before = snapshot(&state);
    let pane_before = active_pane(&before);
    let sibling_paths: Vec<(u64, String)> = pane_before
        .tabs
        .iter()
        .filter(|tab| tab.tab != pane_before.active_tab)
        .map(|tab| (tab.tab.get(), file_path(tab).to_owned()))
        .collect();
    assert!(
        !sibling_paths.is_empty(),
        "there must be a sibling to check"
    );

    wait_for_listing(&state);
    execute(&state, "cursor.down");
    execute(&state, "nav.enter");

    let after = snapshot(&state);
    let pane_after = active_pane(&after);
    for (id, path) in sibling_paths {
        let still = pane_after
            .tabs
            .iter()
            .find(|tab| tab.tab.get() == id)
            .unwrap_or_else(|| panic!("tab {id} must still exist"));
        let now = file_path(still).to_owned();
        assert_eq!(now, path, "tab {id} must not have followed the active tab");
    }
}

/// The other pane's tabs are independent too — `tab.new` is not global.
#[test]
fn tab_new_adds_to_the_active_pane_only() {
    let (state, _dir) = shell();
    let before = snapshot(&state);
    let inactive_before = match before.active_side {
        PaneSide::Left => before.right.tabs.len(),
        PaneSide::Right => before.left.tabs.len(),
    };

    execute(&state, "tab.new");

    let after = snapshot(&state);
    let inactive_after = match after.active_side {
        PaneSide::Left => after.right.tabs.len(),
        PaneSide::Right => after.left.tabs.len(),
    };
    assert_eq!(
        inactive_after, inactive_before,
        "the inactive pane's tab strip must be untouched"
    );
}

/// A listing read names a tab by id, so two tabs on one directory are read
/// independently — the property that makes the panel's `tab` prop meaningful.
#[test]
fn each_tab_is_readable_by_its_own_id() {
    let (state, _dir) = shell();
    execute(&state, "tab.new");
    let ws = settled_active_pane_snapshot(&state);

    for tab in &active_pane(&ws).tabs {
        let window = list_window(&state, tab.tab);
        assert!(
            window.complete,
            "every open tab must have finished enumerating"
        );
        assert_eq!(
            Some(window.total),
            tab.total,
            "the window's total must agree with the tab's own snapshot"
        );
    }
}

/// Paths are never used to address a tab, but they are shown to the user, so
/// the shell must be able to render one for the pane header.
#[test]
fn every_tab_reports_a_path_the_shell_can_display() {
    let (state, dir) = shell();
    let ws = snapshot(&state);
    let shown = active_path(&ws, ws.active_side);
    let canonical = std::fs::canonicalize(dir.path()).expect("canonicalize");
    // Compare in VPath space: Windows `canonicalize` returns a `\\?\`-prefixed
    // path, while the snapshot carries the drive-segment form (`/C/Users/…`).
    // Those are the same place; `Path` equality would say otherwise.
    let shown_vpath = quickthorn_vfs::VPath::parse(&shown).expect("snapshot path is a VPath");
    let on_disk = quickthorn_vfs::VPath::from_os_path(&canonical).expect("canonical is absolute");
    assert_eq!(
        shown_vpath, on_disk,
        "the pane header shows the directory the tab is actually on"
    );
}
