//! File history and on-demand blame (`git-quick-view-diff`) against a real
//! temporary repository.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, Command, DiffRows, DiffStatus, GitBlameAnswer, GitFileHistoryPage, Query, QueryResult,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, PaneSide, SettingsStore,
    Workspace,
};
use quickthorn_vfs::{LocalProvider, MountTable, VPath};

fn git(path: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("run Git");
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).expect("Git text")
}

struct Fixture {
    _temp: tempfile::TempDir,
    ws: Workspace,
    /// Commit summaries, newest first.
    summaries: Vec<&'static str>,
}

/// `old.txt` is committed, edited, renamed to `new.txt`, then edited again.
fn fixture(enabled: bool) -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("old.txt"), "one\ntwo\n").expect("write");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "create"]);
    std::fs::write(repo.join("old.txt"), "one\ntwo\nthree\n").expect("write");
    git(&repo, &["commit", "-qam", "extend"]);
    git(&repo, &["mv", "old.txt", "new.txt"]);
    git(&repo, &["commit", "-qm", "rename"]);
    std::fs::write(repo.join("new.txt"), "zero\none\ntwo\nthree\n").expect("write");
    git(&repo, &["commit", "-qam", "prepend"]);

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
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .session()
        .is_complete()
    {
        assert!(Instant::now() < deadline, "listing did not complete");
        std::thread::sleep(Duration::from_millis(5));
    }
    Fixture {
        _temp: temp,
        ws,
        summaries: vec!["prepend", "rename", "extend", "create"],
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

fn history(ws: &mut Workspace) -> GitFileHistoryPage {
    let QueryResult::GitFileHistory(page) = query(
        ws,
        Query::GitFileHistory {
            offset: 0,
            limit: 50,
        },
    ) else {
        panic!("expected a history page");
    };
    page
}

fn settled_history(ws: &mut Workspace) -> GitFileHistoryPage {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let page = history(ws);
        match &page {
            GitFileHistoryPage::Pending => {}
            GitFileHistoryPage::Ready { loading: true, .. } => {}
            _ => return page,
        }
        assert!(Instant::now() < deadline, "history did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn open_history(ws: &mut Workspace) {
    command(
        ws,
        Command::OpenGitFileHistory {
            path: Some("/new.txt".into()),
        },
    )
    .expect("open history");
}

#[test]
fn history_lists_commits_before_and_after_a_rename_with_each_path() {
    let mut fx = fixture(true);
    open_history(&mut fx.ws);
    let GitFileHistoryPage::Ready {
        file,
        commits,
        has_more,
        total,
        error,
        ..
    } = settled_history(&mut fx.ws)
    else {
        panic!("expected history");
    };
    assert_eq!(file, "new.txt");
    assert_eq!(error, None);
    assert!(!has_more);
    assert_eq!(total, fx.summaries.len());
    let summaries: Vec<_> = commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, fx.summaries);
    let paths: Vec<_> = commits.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["new.txt", "new.txt", "old.txt", "old.txt"]);
    assert_eq!(commits[1].parent_path, "old.txt");
}

#[test]
fn a_new_history_request_cancels_the_outstanding_one() {
    let mut fx = fixture(true);
    // Rapid requests (cursor movement): only the last one is answered.
    for path in ["/old.txt", "/new.txt", "/old.txt", "/new.txt"] {
        command(
            &mut fx.ws,
            Command::OpenGitFileHistory {
                path: Some(path.into()),
            },
        )
        .expect("open history");
    }
    let GitFileHistoryPage::Ready {
        file, generation, ..
    } = settled_history(&mut fx.ws)
    else {
        panic!("expected history");
    };
    assert_eq!(file, "new.txt");
    assert_eq!(generation, 4);
}

fn ready_history(fx: &mut Fixture) -> (u64, Vec<quickthorn_api::GitHistoryCommit>) {
    open_history(&mut fx.ws);
    let GitFileHistoryPage::Ready {
        generation,
        commits,
        ..
    } = settled_history(&mut fx.ws)
    else {
        panic!("expected history");
    };
    (generation, commits)
}

#[test]
fn a_listed_commit_opens_in_the_viewer_and_diffs_against_its_parent() {
    let mut fx = fixture(true);
    let (generation, commits) = ready_history(&mut fx);
    let extend = commits
        .iter()
        .position(|c| c.summary == "extend")
        .expect("extend commit");

    command(
        &mut fx.ws,
        Command::ViewGitHistoryCommit {
            generation,
            index: extend,
        },
    )
    .expect("view at commit");
    let QueryResult::View(view) = query(&mut fx.ws, Query::View { offset: 0, len: 10 }) else {
        panic!("expected a viewer window");
    };
    let text = serde_json::to_string(&view).expect("view JSON");
    assert!(text.contains("three") && !text.contains("zero"), "{text}");

    command(
        &mut fx.ws,
        Command::DiffGitHistoryCommit {
            generation,
            index: extend,
        },
    )
    .expect("diff against parent");
    let deadline = Instant::now() + Duration::from_secs(30);
    let answer = loop {
        let QueryResult::DiffWindow(answer) =
            query(&mut fx.ws, Query::DiffWindow { offset: 0, len: 32 })
        else {
            panic!("expected a diff window");
        };
        if answer.status != DiffStatus::Comparing {
            break answer;
        }
        assert!(Instant::now() < deadline, "diff did not finish");
        std::thread::sleep(Duration::from_millis(5));
    };
    let Some(DiffRows::Text { rows }) = &answer.window else {
        panic!("expected text rows: {answer:?}");
    };
    let changed: Vec<_> = rows
        .iter()
        .filter(|row| row.left.as_ref().map(|l| &l.text) != row.right.as_ref().map(|r| &r.text))
        .map(|row| {
            (
                row.left.as_ref().map(|l| l.text.clone()),
                row.right.as_ref().map(|r| r.text.clone()),
            )
        })
        .collect();
    assert_eq!(changed, [(None, Some("three".to_owned()))]);
    let labels = answer.labels.expect("labels");
    assert!(labels[1].contains("old.txt"), "{labels:?}");

    // The first commit has no parent: the old side is empty.
    let create = commits.len() - 1;
    command(
        &mut fx.ws,
        Command::DiffGitHistoryCommit {
            generation,
            index: create,
        },
    )
    .expect("diff the first commit");
    let first = loop {
        let QueryResult::DiffWindow(answer) =
            query(&mut fx.ws, Query::DiffWindow { offset: 0, len: 32 })
        else {
            panic!("expected a diff window");
        };
        if answer.status != DiffStatus::Comparing {
            break answer;
        }
        assert!(Instant::now() < deadline, "diff did not finish");
        std::thread::sleep(Duration::from_millis(5));
    };
    let labels = first.labels.clone().expect("labels");
    assert!(labels[0].contains("No parent"), "{labels:?}");
    let Some(DiffRows::Text { rows }) = &first.window else {
        panic!("expected text rows: {first:?}");
    };
    assert!(
        rows.iter()
            .all(|row| row.left.is_none() && row.right.is_some()),
        "{rows:?}"
    );

    let stale = command(
        &mut fx.ws,
        Command::ViewGitHistoryCommit {
            generation: generation + 1,
            index: 0,
        },
    )
    .expect_err("stale generation");
    assert!(stale.reason.contains("history"), "{stale:?}");
}

fn settled_blame(ws: &mut Workspace) -> GitBlameAnswer {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let QueryResult::GitBlame(answer) = query(ws, Query::GitBlame) else {
            panic!("expected blame");
        };
        if answer != GitBlameAnswer::Pending {
            return answer;
        }
        assert!(Instant::now() < deadline, "blame did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn blame_runs_only_on_request_for_the_requested_lines() {
    let mut fx = fixture(true);
    assert_eq!(settled_blame(&mut fx.ws), GitBlameAnswer::Idle);
    let (_, commits) = ready_history(&mut fx);
    let oid = |summary: &str| {
        commits
            .iter()
            .find(|c| c.summary == summary)
            .expect("commit")
            .oid
            .clone()
    };
    command(
        &mut fx.ws,
        Command::BlameGitFile {
            path: Some("/new.txt".into()),
            start: 1,
            end: 3,
        },
    )
    .expect("blame");
    let GitBlameAnswer::Ready {
        file,
        start,
        end,
        lines,
    } = settled_blame(&mut fx.ws)
    else {
        panic!("expected blame lines");
    };
    assert_eq!((file.as_str(), start, end), ("new.txt", 1, 3));
    let got: Vec<_> = lines.iter().map(|l| (l.line, l.oid.clone())).collect();
    assert_eq!(
        got,
        [(1, oid("prepend")), (2, oid("create")), (3, oid("create"))]
    );
    assert!(lines.iter().all(|l| l.author == "Fixture" && l.time > 0));

    command(&mut fx.ws, Command::CancelGitBlame).expect("cancel");
    assert_eq!(settled_blame(&mut fx.ws), GitBlameAnswer::Idle);

    let error = command(
        &mut fx.ws,
        Command::BlameGitFile {
            path: Some("/new.txt".into()),
            start: 1,
            end: 1000,
        },
    )
    .expect_err("too many lines");
    assert!(error.reason.contains("500"), "{error:?}");
}

#[test]
fn git_disabled_refuses_history_and_blame_without_running_git() {
    let mut fx = fixture(false);
    for refused in [
        Command::OpenGitFileHistory {
            path: Some("/new.txt".into()),
        },
        Command::LoadMoreGitFileHistory,
        Command::ViewGitHistoryCommit {
            generation: 1,
            index: 0,
        },
        Command::DiffGitHistoryCommit {
            generation: 1,
            index: 0,
        },
        Command::BlameGitFile {
            path: Some("/new.txt".into()),
            start: 1,
            end: 2,
        },
    ] {
        let error = command(&mut fx.ws, refused.clone()).expect_err("Git is off");
        assert!(error.reason.contains("disabled"), "{refused:?}: {error:?}");
    }
    assert_eq!(history(&mut fx.ws), GitFileHistoryPage::Disabled);
    let QueryResult::GitBlame(blame) = query(&mut fx.ws, Query::GitBlame) else {
        panic!("expected blame");
    };
    assert_eq!(blame, GitBlameAnswer::Disabled);
}

/// Review finding (group 2, round 1): `git log --follow` on a folder lists
/// other files' commits, so history and blame refuse folders.
#[test]
fn review_round1_history_and_blame_refuse_a_folder() {
    let mut fx = fixture(true);
    std::fs::create_dir(fx._temp.path().join("repo").join("sub")).expect("folder");
    let error = command(
        &mut fx.ws,
        Command::OpenGitFileHistory {
            path: Some("/sub".into()),
        },
    )
    .expect_err("a folder has no file history");
    assert!(error.reason.contains("folder"), "{error:?}");
    let error = command(
        &mut fx.ws,
        Command::BlameGitFile {
            path: Some("/sub".into()),
            start: 1,
            end: 3,
        },
    )
    .expect_err("a folder has no blame");
    assert!(error.reason.contains("folder"), "{error:?}");
}

/// `git.file_history` (palette, TUI, desktop) opens the cursor file's history.
#[test]
fn palette_git_file_history_opens_the_cursor_files_history() {
    let mut fx = fixture(true);
    let tab = fx.ws.column(PaneSide::Left).active().id();
    let QueryResult::Window(window) = query(
        &mut fx.ws,
        Query::ListWindow {
            tab,
            offset: 0,
            len: 100,
        },
    ) else {
        panic!("expected listing window");
    };
    let index = window
        .rows
        .iter()
        .position(|row| row.name == "new.txt")
        .expect("new.txt listed");
    for (id, args) in [
        ("cursor.to", serde_json::json!({ "index": index })),
        ("git.file_history", serde_json::json!(null)),
    ] {
        command(
            &mut fx.ws,
            Command::Execute {
                binding_chord: None,
                id: id.into(),
                args,
            },
        )
        .expect(id);
    }
    let GitFileHistoryPage::Ready { file, total, .. } = settled_history(&mut fx.ws) else {
        panic!("expected history");
    };
    assert_eq!((file.as_str(), total), ("new.txt", fx.summaries.len()));
}

/// git-quick-view-diff group 3 review: blame belongs to the file it was asked
/// for; opening a file's history drops blame left from before.
#[test]
fn review_round1_opening_history_drops_the_previous_blame() {
    let mut fx = fixture(true);
    command(
        &mut fx.ws,
        Command::BlameGitFile {
            path: Some("/new.txt".into()),
            start: 1,
            end: 3,
        },
    )
    .expect("blame");
    assert!(matches!(
        settled_blame(&mut fx.ws),
        GitBlameAnswer::Ready { .. }
    ));
    open_history(&mut fx.ws);
    assert_eq!(settled_blame(&mut fx.ws), GitBlameAnswer::Idle);
}
