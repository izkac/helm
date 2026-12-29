//! Integration tests for `quickthorn-cli workspace`'s selection directives (Task
//! 8.3): toggle/pattern-select/deselect/invert/select-all, reported via
//! `query selection <pane>`, asserted as the exact resulting selection SET
//! (never a substring of combined output).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// Same fixture shape as `tests/workspace_navigation.rs`: files of distinct
/// extensions/sizes plus a `sub` subdirectory, so pattern/filter scoping has
/// something genuine to discriminate.
fn sample_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("alpha.txt"), vec![0u8; 900]).expect("write alpha.txt");
    fs::write(dir.path().join("beta.txt"), vec![0u8; 10]).expect("write beta.txt");
    fs::write(dir.path().join("gamma.log"), vec![0u8; 400]).expect("write gamma.log");
    fs::create_dir(dir.path().join("sub")).expect("create sub");
    fs::write(dir.path().join("sub").join("inner.txt"), vec![0u8; 5]).expect("write inner.txt");
    dir
}

fn run_workspace_script(root: &Path, script: &str) -> Output {
    // Unique non-existent store path per spawn so a later process on the same
    // --root does not restore tabs from an earlier flush, and so we take the
    // missing-file → --root open path (not open_from_session on an empty file).
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin must be piped")
        .write_all(script.as_bytes())
        .expect("write script to stdin");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

/// Parse every `selection: ...` line out of `script`'s combined stdout, in
/// order, each as a `BTreeSet` of names (`(none)` maps to the empty set) —
/// letting a test with SEVERAL `query selection` directives in one script
/// assert on each snapshot precisely, without depending on line counts from
/// interleaved `query window` output.
fn selection_snapshots(root: &Path, script: &str) -> Vec<BTreeSet<String>> {
    let output = run_workspace_script(root, script);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("selection: "))
        .map(|rest| {
            if rest == "(none)" {
                BTreeSet::new()
            } else {
                rest.split(' ').map(str::to_owned).collect()
            }
        })
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

/// quickthorn-cli-ls-workspace-session spec, "Pattern selection is observable"
/// scenario: selecting by `*.txt` in a directory with text and non-text
/// files reports exactly the `.txt` entries.
#[test]
fn pattern_select_marks_exactly_the_matching_entries() {
    let dir = sample_dir();
    let snapshots = selection_snapshots(
        dir.path(),
        "exec select.pattern {\"pattern\":\"*.txt\"}\nquery selection left\n",
    );
    assert_eq!(snapshots, vec![set(&["alpha.txt", "beta.txt"])]);
}

/// The mutation-testing guard the group brief calls out by name: selection
/// must survive a re-sort that reorders the view — the SAME entries remain
/// selected before and after `view.sort` changes the printed row order.
#[test]
fn selection_survives_a_resort_that_reorders_the_view() {
    let dir = sample_dir();
    let snapshots = selection_snapshots(
        dir.path(),
        "exec select.pattern {\"pattern\":\"*.txt\"}\n\
         query selection left\n\
         exec view.sort {\"key\":\"Size\",\"direction\":\"Desc\"}\n\
         query selection left\n",
    );
    assert_eq!(
        snapshots,
        vec![
            set(&["alpha.txt", "beta.txt"]),
            set(&["alpha.txt", "beta.txt"])
        ],
        "the selection set must be IDENTICAL before and after the re-sort"
    );
}

/// A filtered-out entry must never be selected by a pattern command, even
/// when the pattern would otherwise match it.
#[test]
fn filtered_out_entry_is_not_selected_by_a_pattern_command() {
    let dir = sample_dir();
    let snapshots = selection_snapshots(
        dir.path(),
        "exec nav.quick_filter {\"pattern\":\"beta\"}\n\
         exec select.pattern {\"pattern\":\"*.txt\"}\n\
         query selection left\n",
    );
    assert_eq!(
        snapshots,
        vec![set(&["beta.txt"])],
        "alpha.txt matches the pattern too, but the active filter hides it \
         from the view select.pattern operates over"
    );
}

/// Navigation reassigns `EntryId`s, so it must clear the selection entirely
/// — `select.all` selects every visible entry, then `nav.enter` must leave
/// none selected.
#[test]
fn navigation_clears_selection_because_entry_ids_are_reassigned() {
    let dir = sample_dir();
    let snapshots = selection_snapshots(
        dir.path(),
        "exec select.all\n\
         query selection left\n\
         exec cursor.first\n\
         exec cursor.down\n\
         exec nav.enter\n\
         query selection left\n",
    );
    assert_eq!(
        snapshots,
        vec![
            set(&["alpha.txt", "beta.txt", "gamma.log", "sub"]),
            BTreeSet::new(),
        ],
        "select.all must mark every entry, and nav.enter must clear it entirely"
    );
}

/// `deselect_by_pattern` narrows a full selection down to whatever wasn't
/// targeted by the pattern.
#[test]
fn pattern_deselect_removes_only_matching_entries_from_a_full_selection() {
    let dir = sample_dir();
    let snapshots = selection_snapshots(
        dir.path(),
        "exec select.all\n\
         exec select.pattern_deselect {\"pattern\":\"*.txt\"}\n\
         query selection left\n",
    );
    assert_eq!(
        snapshots,
        vec![set(&["gamma.log", "sub"])],
        "select.all then deselecting *.txt must leave exactly the non-.txt entries selected"
    );
}

/// `select.toggle` (`Insert`): toggles the cursor entry's selection and
/// advances the cursor to the next row — asserted on BOTH the resulting
/// selection set and the resulting cursor position.
#[test]
fn toggle_selects_the_cursor_entry_and_advances_the_cursor() {
    let dir = sample_dir();
    let output = run_workspace_script(
        dir.path(),
        "exec cursor.first\nexec cursor.down\nexec select.toggle\nquery selection left\nquery cursor left\n",
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines,
        vec!["selection: sub", "cursor: alpha.txt"],
        "cursor.first lands on the parent entry and the next row is `sub` (dirs sort \
         first); select.toggle must \
         select it AND advance the cursor to the next row (alpha.txt)"
    );
}

/// Pointer-modifier commands cross the real `quickthorn-cli workspace` script
/// entrypoint. Expected indices come from the fixture's documented visible
/// order rather than being copied from the feature brief.
#[test]
fn modifier_commands_report_exact_selected_basenames_and_cursor() {
    let dir = sample_dir();
    // View index 0 of a non-root directory is the parent entry.
    let fixture_order = ["..", "sub", "alpha.txt", "beta.txt", "gamma.log"];
    let index_of = |name: &str| {
        fixture_order
            .iter()
            .position(|candidate| *candidate == name)
            .unwrap_or_else(|| panic!("fixture row {name:?} must exist"))
    };
    let toggle_target = "beta.txt";
    let range_anchor = "alpha.txt";
    let range_target = "gamma.log";
    let anchor_index = index_of(range_anchor);
    let target_index = index_of(range_target);
    let script = format!(
        "exec select.toggle_at {{\"index\":{}}}\n\
         query selection left\n\
         query cursor left\n\
         exec cursor.to {{\"index\":{}}}\n\
         exec select.range_to {{\"index\":{},\"additive\":false}}\n\
         query selection left\n\
         query cursor left\n",
        index_of(toggle_target),
        anchor_index,
        target_index,
    );

    let output = run_workspace_script(dir.path(), &script);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.starts_with("selection: ") || line.starts_with("cursor: "))
        .map(str::to_owned)
        .collect();
    let expected_range: BTreeSet<&str> = fixture_order[anchor_index..=target_index]
        .iter()
        .copied()
        .collect();
    let expected_selection = format!(
        "selection: {}",
        expected_range.into_iter().collect::<Vec<_>>().join(" ")
    );
    assert_eq!(
        actual,
        vec![
            format!("selection: {toggle_target}"),
            format!("cursor: {toggle_target}"),
            expected_selection,
            format!("cursor: {range_target}"),
        ],
        "the CLI must expose both commands' exact domain outcomes"
    );
}

/// `select.invert` flips every entry in the active view — an entry that WAS
/// selected becomes unselected and vice versa.
#[test]
fn invert_flips_every_entry_in_the_active_view() {
    let dir = sample_dir();
    let snapshots = selection_snapshots(
        dir.path(),
        "exec cursor.first\n\
         exec cursor.down\n\
         exec select.toggle\n\
         exec select.invert\n\
         query selection left\n",
    );
    assert_eq!(
        snapshots,
        vec![set(&["alpha.txt", "beta.txt", "gamma.log"])],
        "select.toggle selects `sub`; select.invert must flip every entry, \
         leaving everything EXCEPT `sub` selected"
    );
}
