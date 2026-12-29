//! Staged/unstaged Git diffs through Git Changes rows and Quick View
//! (`git-quick-view-diff`), against a real temporary repository.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, Command, DiffRows, DiffStatus, DiffWindowAnswer, GitChangesPage, GitDiffKind, Query,
    QueryResult, QuickViewGitDiff,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, PaneSide, SettingsStore,
    Workspace,
};
use quickthorn_vfs::{LocalProvider, MountTable, VPath};
use serde_json::json;

fn git(path: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(path)
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .expect("run Git");
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).expect("Git text")
}

fn commit(repo: &Path, message: &str) {
    git(
        repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            message,
        ],
    );
}

/// `notes.txt`: line 2 edited and staged, then line 3 edited on disk.
/// `added.txt` is new in the index, `gone.txt` is deleted on disk only and
/// `clean.txt` has no changes.
struct Fixture {
    _temp: tempfile::TempDir,
    ws: Workspace,
}

const COMMITTED: &str = "alpha\nbravo\ncharlie\n";
const STAGED: &str = "alpha\nBRAVO\ncharlie\n";
const ON_DISK: &str = "alpha\nBRAVO\nCHARLIE\n";

fn fixture(enabled: bool) -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("notes.txt"), COMMITTED).expect("notes");
    std::fs::write(repo.join("gone.txt"), "going\n").expect("gone");
    std::fs::write(repo.join("clean.txt"), "same\n").expect("clean");
    git(&repo, &["add", "."]);
    commit(&repo, "base");
    std::fs::write(repo.join("notes.txt"), STAGED).expect("stage edit");
    std::fs::write(repo.join("added.txt"), "fresh\nfile\n").expect("added");
    git(&repo, &["add", "notes.txt", "added.txt"]);
    std::fs::write(repo.join("notes.txt"), ON_DISK).expect("disk edit");
    std::fs::remove_file(repo.join("gone.txt")).expect("delete on disk");

    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(LocalProvider::new(
            std::fs::canonicalize(&repo).expect("canonical repo"),
        )),
    );
    let settings = SettingsStore::at(temp.path().join("settings.toml"));
    let mut values = settings.load().expect("settings");
    values.vcs.git = enabled;
    settings.save(&values).expect("save settings");
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    ws.set_settings_store(settings);
    wait(
        || {
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file tab")
                .session()
                .is_complete()
        },
        "listing",
    );
    Fixture { _temp: temp, ws }
}

fn wait(mut ready: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "{what} did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn command(ws: &mut Workspace, command: Command) -> Result<(), ApiError> {
    handle_command(ws, &build_registry().expect("registry"), command).map(|_| ())
}

fn query(ws: &mut Workspace, query: Query) -> QueryResult {
    handle_query(
        Some(ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        query,
    )
    .expect("query")
}

fn ready_changes(ws: &mut Workspace) -> (u64, Vec<quickthorn_api::GitChangeRow>) {
    command(
        ws,
        Command::OpenGitChanges {
            pane: PaneSide::Left,
        },
    )
    .expect("open Git Changes");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let QueryResult::GitChanges(GitChangesPage::Ready {
            generation,
            rows,
            refreshing: false,
            ..
        }) = query(
            ws,
            Query::GitChanges {
                offset: 0,
                limit: 50,
            },
        ) {
            if generation != 0 {
                return (generation, rows);
            }
        }
        assert!(Instant::now() < deadline, "Git Changes did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn settled_diff(ws: &mut Workspace) -> DiffWindowAnswer {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let QueryResult::DiffWindow(answer) = query(ws, Query::DiffWindow { offset: 0, len: 32 })
        else {
            panic!("expected a diff window");
        };
        if answer.status != DiffStatus::Comparing && !answer.window_pending {
            return answer;
        }
        assert!(Instant::now() < deadline, "comparison did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `(left, right)` texts of the rows that differ.
fn changed_lines(answer: &DiffWindowAnswer) -> Vec<(Option<String>, Option<String>)> {
    assert_eq!(answer.status, DiffStatus::Ready, "{answer:?}");
    let Some(DiffRows::Text { rows }) = &answer.window else {
        panic!("expected text rows: {answer:?}");
    };
    rows.iter()
        .map(|row| {
            (
                row.left.as_ref().map(|line| line.text.clone()),
                row.right.as_ref().map(|line| line.text.clone()),
            )
        })
        .filter(|(left, right)| left != right)
        .collect()
}

/// The lines that differ between two fixture texts, in order.
fn expected_changes(left: &str, right: &str) -> Vec<(Option<String>, Option<String>)> {
    let (left, right): (Vec<_>, Vec<_>) = (left.lines().collect(), right.lines().collect());
    (0..left.len().max(right.len()))
        .map(|i| {
            (
                left.get(i).map(|s| s.to_string()),
                right.get(i).map(|s| s.to_string()),
            )
        })
        .filter(|(l, r)| l != r)
        .collect()
}

fn row_index(rows: &[quickthorn_api::GitChangeRow], path: &str) -> usize {
    rows.iter()
        .position(|row| row.path == path)
        .unwrap_or_else(|| panic!("{path} must be a Git change: {rows:?}"))
}

fn diff_row(ws: &mut Workspace, path: &str, kind: GitDiffKind) -> DiffWindowAnswer {
    let (generation, rows) = ready_changes(ws);
    command(
        ws,
        Command::DiffGitChange {
            generation,
            index: row_index(&rows, path),
            kind,
        },
    )
    .expect("diff the change");
    settled_diff(ws)
}

#[test]
fn git_changes_row_diffs_staged_and_unstaged_edits_separately() {
    let mut fx = fixture(true);
    let staged = diff_row(&mut fx.ws, "notes.txt", GitDiffKind::Staged);
    assert_eq!(changed_lines(&staged), expected_changes(COMMITTED, STAGED));
    let labels = staged.labels.clone().expect("staged labels");
    assert!(
        labels[0].contains("HEAD") && labels[1].contains("Staged"),
        "{labels:?}"
    );

    let unstaged = diff_row(&mut fx.ws, "notes.txt", GitDiffKind::Unstaged);
    assert_eq!(changed_lines(&unstaged), expected_changes(STAGED, ON_DISK));
    let labels = unstaged.labels.clone().expect("unstaged labels");
    assert!(
        labels[0].contains("Staged") && labels[1].contains("On disk"),
        "{labels:?}"
    );
}

#[test]
fn added_and_deleted_files_diff_against_an_empty_side() {
    let mut fx = fixture(true);
    let added = diff_row(&mut fx.ws, "added.txt", GitDiffKind::Staged);
    assert_eq!(changed_lines(&added), expected_changes("", "fresh\nfile\n"));
    let labels = added.labels.clone().expect("labels");
    assert!(labels[0].contains("not in HEAD"), "{labels:?}");

    let gone = diff_row(&mut fx.ws, "gone.txt", GitDiffKind::Unstaged);
    assert_eq!(changed_lines(&gone), expected_changes("going\n", ""));
    let labels = gone.labels.clone().expect("labels");
    assert!(labels[1].contains("deleted"), "{labels:?}");
}

#[test]
fn a_row_without_that_kind_of_change_is_refused() {
    let mut fx = fixture(true);
    let (generation, rows) = ready_changes(&mut fx.ws);
    let error = command(
        &mut fx.ws,
        Command::DiffGitChange {
            generation,
            index: row_index(&rows, "added.txt"),
            kind: GitDiffKind::Unstaged,
        },
    )
    .expect_err("added.txt has no unstaged edits");
    assert!(error.reason.contains("no unstaged"), "{error:?}");
}

fn cursor_to(ws: &mut Workspace, name: &str) {
    let QueryResult::Window(window) = query(
        ws,
        Query::ListWindow {
            tab: ws.column(PaneSide::Left).active().id(),
            offset: 0,
            len: 100,
        },
    ) else {
        panic!("expected listing window");
    };
    let index = window
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| panic!("{name} must be listed"));
    command(
        ws,
        Command::Execute {
            binding_chord: None,
            id: "cursor.to".into(),
            args: json!({ "index": index }),
        },
    )
    .expect("move cursor");
}

fn quick_diff(ws: &mut Workspace) -> QuickViewGitDiff {
    let QueryResult::QuickViewGitDiff(answer) =
        query(ws, Query::QuickViewGitDiff { offset: 0, len: 32 })
    else {
        panic!("expected a Quick View Git diff");
    };
    answer
}

/// Poll until the cursor file's Git status is known and any diff settled.
fn settled_quick_diff(ws: &mut Workspace) -> QuickViewGitDiff {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        // Listing windows are what publish the pane's Git status.
        let tab = ws.column(PaneSide::Left).active().id();
        query(
            ws,
            Query::ListWindow {
                tab,
                offset: 0,
                len: 100,
            },
        );
        let answer = quick_diff(ws);
        let settled = match &answer.window {
            Some(window) => window.status != DiffStatus::Comparing && !window.window_pending,
            None => !answer.available.is_empty(),
        };
        if settled {
            return answer;
        }
        assert!(Instant::now() < deadline, "Quick View diff did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn quick_view_shows_the_chosen_diff_for_a_changed_file() {
    let mut fx = fixture(true);
    command(
        &mut fx.ws,
        Command::SetQuickViewGitDiff {
            kind: Some(GitDiffKind::Unstaged),
        },
    )
    .expect("choose unstaged");
    command(
        &mut fx.ws,
        Command::Execute {
            binding_chord: None,
            id: "view.quick_toggle".into(),
            args: json!(null),
        },
    )
    .expect("quick view on");
    cursor_to(&mut fx.ws, "notes.txt");
    let answer = settled_quick_diff(&mut fx.ws);
    assert_eq!(answer.kind, Some(GitDiffKind::Unstaged));
    assert_eq!(
        answer.available,
        [GitDiffKind::Staged, GitDiffKind::Unstaged]
    );
    let window = answer.window.expect("unstaged diff");
    assert_eq!(changed_lines(&window), expected_changes(STAGED, ON_DISK));

    command(
        &mut fx.ws,
        Command::SetQuickViewGitDiff {
            kind: Some(GitDiffKind::Staged),
        },
    )
    .expect("choose staged");
    let window = settled_quick_diff(&mut fx.ws).window.expect("staged diff");
    assert_eq!(changed_lines(&window), expected_changes(COMMITTED, STAGED));

    // An unchanged file keeps the normal preview.
    cursor_to(&mut fx.ws, "clean.txt");
    std::thread::sleep(Duration::from_millis(50));
    let answer = quick_diff(&mut fx.ws);
    assert!(
        answer.available.is_empty() && answer.window.is_none(),
        "{answer:?}"
    );

    command(&mut fx.ws, Command::SetQuickViewGitDiff { kind: None }).expect("diff off");
    cursor_to(&mut fx.ws, "notes.txt");
    let answer = quick_diff(&mut fx.ws);
    assert_eq!(answer.kind, None);
    assert!(answer.window.is_none(), "{answer:?}");
}

#[test]
fn git_disabled_refuses_diffs_and_keeps_the_normal_preview() {
    let mut fx = fixture(false);
    let error = command(
        &mut fx.ws,
        Command::DiffGitChange {
            generation: 1,
            index: 0,
            kind: GitDiffKind::Staged,
        },
    )
    .expect_err("Git is off");
    assert!(error.reason.contains("disabled"), "{error:?}");
    let error = command(
        &mut fx.ws,
        Command::SetQuickViewGitDiff {
            kind: Some(GitDiffKind::Staged),
        },
    )
    .expect_err("Git is off");
    assert!(error.reason.contains("disabled"), "{error:?}");
    let answer = quick_diff(&mut fx.ws);
    assert!(answer.window.is_none() && answer.available.is_empty());
}

/// The comparison's Ignore case / Ignore whitespace toggles re-read the Git
/// versions instead of falling back to two files on disk.
#[test]
fn changing_options_compares_the_same_git_versions_again() {
    let mut fx = fixture(true);
    let unstaged = diff_row(&mut fx.ws, "notes.txt", GitDiffKind::Unstaged);
    assert_eq!(changed_lines(&unstaged), expected_changes(STAGED, ON_DISK));

    command(
        &mut fx.ws,
        Command::Execute {
            binding_chord: None,
            id: "compare.files".into(),
            args: json!({ "session": unstaged.session, "ignore_case": true }),
        },
    )
    .expect("compare again ignoring case");
    let ignoring = settled_diff(&mut fx.ws);
    assert_ne!(ignoring.session, unstaged.session);
    assert_eq!(ignoring.labels, unstaged.labels);
    assert_eq!(unstaged.hunk_count, Some(1), "{unstaged:?}");
    assert_eq!(ignoring.hunk_count, Some(0), "{ignoring:?}");
}

/// Review finding (group 2, round 1): turning Git off refuses re-running a
/// Git comparison and forgets the Quick View choice.
#[test]
fn review_round1_turning_git_off_refuses_and_forgets_git_comparisons() {
    let mut fx = fixture(true);
    command(
        &mut fx.ws,
        Command::SetQuickViewGitDiff {
            kind: Some(GitDiffKind::Unstaged),
        },
    )
    .expect("choose unstaged");
    let unstaged = diff_row(&mut fx.ws, "notes.txt", GitDiffKind::Unstaged);
    command(&mut fx.ws, Command::SetGitEnabled { enabled: false }).expect("Git off");

    let error = command(
        &mut fx.ws,
        Command::Execute {
            binding_chord: None,
            id: "compare.files".into(),
            args: json!({ "session": unstaged.session, "ignore_case": true }),
        },
    )
    .expect_err("Git is off");
    assert!(error.reason.contains("disabled"), "{error:?}");
    assert_eq!(quick_diff(&mut fx.ws).kind, None);
}

/// Review finding (group 2, round 1): the Hex toggle (`text_limit_bytes: 0`)
/// re-runs a Git comparison byte by byte.
#[test]
fn review_round1_the_hex_toggle_reruns_a_git_comparison_as_bytes() {
    let mut fx = fixture(true);
    let unstaged = diff_row(&mut fx.ws, "notes.txt", GitDiffKind::Unstaged);
    command(
        &mut fx.ws,
        Command::Execute {
            binding_chord: None,
            id: "compare.files".into(),
            args: json!({ "session": unstaged.session, "text_limit_bytes": 0 }),
        },
    )
    .expect("compare as bytes");
    let bytes = settled_diff(&mut fx.ws);
    assert_eq!(
        bytes.mode,
        Some(quickthorn_api::DiffMode::Binary),
        "{bytes:?}"
    );
    assert_eq!(bytes.labels, unstaged.labels);
}

/// `git.quick_view_diff` (palette, TUI): File → each offered diff → File.
#[test]
fn palette_git_quick_view_diff_cycles_through_the_offered_diffs() {
    let mut fx = fixture(true);
    let toggle = |ws: &mut Workspace| {
        command(
            ws,
            Command::Execute {
                binding_chord: None,
                id: "git.quick_view_diff".into(),
                args: json!(null),
            },
        )
    };
    command(
        &mut fx.ws,
        Command::Execute {
            binding_chord: None,
            id: "view.quick_toggle".into(),
            args: json!(null),
        },
    )
    .expect("quick view on");
    cursor_to(&mut fx.ws, "notes.txt");
    settled_quick_diff(&mut fx.ws);
    let mut kinds = Vec::new();
    for _ in 0..3 {
        toggle(&mut fx.ws).expect("cycle");
        kinds.push(quick_diff(&mut fx.ws).kind);
    }
    assert_eq!(
        kinds,
        [Some(GitDiffKind::Staged), Some(GitDiffKind::Unstaged), None]
    );

    cursor_to(&mut fx.ws, "clean.txt");
    let error = toggle(&mut fx.ws).expect_err("nothing to compare");
    assert!(error.reason.contains("no Git changes"), "{error:?}");
}
