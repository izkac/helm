use super::*;
use crate::command::PaneSide;
use crate::settings::{SettingsStore, VcsSettings};
use quickthorn_vfs::{MountTable, VPath};
use std::fs;
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn run_git(root: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(name);
        }
    }
    let output = cmd
        .current_dir(root)
        .args([
            "-c",
            "user.name=Quickthorn Test",
            "-c",
            "user.email=quickthorn@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn wait_ready(ws: &Workspace, side: PaneSide) -> quickthorn_api::WindowResult {
    let tab = ws.column(side).active();
    let file = tab.file().expect("file tab");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let w = file.session().query_window(0, 200);
        if w.complete {
            return w;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "listing did not complete"
        );
        std::thread::yield_now();
    }
}

fn setup_test_repo() -> Option<(tempfile::TempDir, PathBuf, PathBuf)> {
    if !quickthorn_vcs::installed() {
        return None;
    }
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let stores = temp.path().join("stores");
    fs::create_dir_all(&stores).expect("stores");
    fs::create_dir_all(&repo).expect("create repo");
    run_git(&repo, &["init", "-q", "-b", "main", "--template="]);
    fs::write(repo.join("a.txt"), "a0\n").expect("write a");
    fs::write(repo.join("b.txt"), "b0\n").expect("write b");
    fs::write(repo.join("c.txt"), "c0\n").expect("write c");
    fs::create_dir_all(repo.join("subdir")).expect("mkdir subdir");
    fs::write(repo.join("subdir/nested.txt"), "n0\n").expect("write nested");
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-qm", "initial"]);
    Some((temp, repo, stores))
}

fn workspace_in_repo(repo: &Path, stores: &Path, git_enabled: bool) -> Workspace {
    let canonical = fs::canonicalize(repo).expect("canonicalize repo");
    let vpath = VPath::from_os_path(&canonical).expect("vpath");
    let mut ws =
        Workspace::new(MountTable::platform_local(), vpath.clone(), vpath).expect("workspace");
    let store = SettingsStore::at(stores.join("settings.toml"));
    let settings = crate::settings::Settings {
        vcs: VcsSettings {
            git: git_enabled,
            ..VcsSettings::default()
        },
        ..crate::settings::Settings::default()
    };
    store.save(&settings).expect("save settings");
    ws.set_settings_store(store);
    let _ = wait_ready(&ws, PaneSide::Left);
    ws
}

#[test]
fn stage_requests_confirmation_for_staged_and_unstaged_file_and_declining_leaves_index_unchanged() {
    let Some((_temp, repo, stores)) = setup_test_repo() else {
        return;
    };

    // Edit, stage, and edit `c.txt` again so it has both staged and unstaged edits (`MM`).
    fs::write(repo.join("c.txt"), "c1-staged\n").expect("write c1");
    run_git(&repo, &["add", "--", "c.txt"]);
    fs::write(repo.join("c.txt"), "c2-unstaged\n").expect("write c2");

    let mut ws = workspace_in_repo(&repo, &stores, true);
    let outcome = ws
        .stage_git_files(Some(vec!["c.txt".into()]), false)
        .expect("stage prompt");

    let GitStageOutcome::ConfirmationRequired(prompt) = outcome else {
        panic!("expected ConfirmationRequired, got {outcome:?}");
    };
    assert_eq!(prompt.overwrite_files, vec!["c.txt"]);
    assert!(prompt.message.contains("c.txt"));
    assert!(prompt.message.to_lowercase().contains("replace"));
    assert!(prompt.undo_notice.contains("undo"));
    assert_eq!(ws.pending_git_stage_prompt(), Some(prompt));

    // Declining runs nothing and leaves staged blob as `c1-staged\n`.
    let declined = ws.confirm_git_stage(false).expect("decline");
    assert!(matches!(declined, GitStageOutcome::Declined { .. }));
    assert!(ws.pending_git_stage_prompt().is_none());
    let staged_blob = run_git(&repo, &["show", ":c.txt"]);
    assert_eq!(staged_blob, "c1-staged\n");
    let status = quickthorn_vcs::scan(&repo, &AtomicBool::new(false)).expect("scan");
    assert_eq!(status.changes[0].markers, *b"MM");

    // Re-requesting and confirming replaces the staged blob and requests rescan.
    let again = ws
        .stage_git_files(Some(vec!["c.txt".into()]), false)
        .expect("prompt again");
    assert!(matches!(again, GitStageOutcome::ConfirmationRequired(_)));
    let rescans_before = ws.git_staging.rescan_requests();
    let applied = ws.confirm_git_stage(true).expect("confirm stage");
    let GitStageOutcome::Applied {
        action,
        files,
        undoable,
        undo_notice,
        message,
        ..
    } = applied
    else {
        panic!("expected Applied, got {applied:?}");
    };
    assert_eq!(action, GitIndexActionKind::Stage);
    assert_eq!(files, vec!["c.txt"]);
    assert!(!undoable);
    assert!(undo_notice.contains("undo"));
    assert!(message.contains("undo"));
    assert_eq!(ws.git_staging.rescan_requests(), rescans_before + 1);
    assert_eq!(run_git(&repo, &["show", ":c.txt"]), "c2-unstaged\n");
}

#[test]
fn stage_and_unstage_from_ordinary_pane_marked_files_triggers_rescan() {
    let Some((_temp, repo, stores)) = setup_test_repo() else {
        return;
    };

    fs::write(repo.join("a.txt"), "a1\n").expect("write a1");
    fs::write(repo.join("b.txt"), "b1\n").expect("write b1");

    let mut ws = workspace_in_repo(&repo, &stores, true);
    let window = wait_ready(&ws, PaneSide::Left);
    let parent_offset = u64::from(ws.active_tab().file().expect("file").has_parent());
    let indices: Vec<u64> = window
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.name == "a.txt" || row.name == "b.txt")
        .map(|(i, _)| i as u64 + parent_offset)
        .collect();
    assert_eq!(indices.len(), 2);
    for index in indices {
        ws.toggle_selection_at(index).expect("mark file");
    }

    let rescans_before = ws.git_staging.rescan_requests();
    let staged = ws.stage_git_files(None, false).expect("stage marked");
    assert!(matches!(
        staged,
        GitStageOutcome::Applied {
            action: GitIndexActionKind::Stage,
            undoable: false,
            ..
        }
    ));
    assert_eq!(ws.git_staging.rescan_requests(), rescans_before + 1);
    let porcelain = run_git(&repo, &["status", "--porcelain"]);
    assert!(porcelain.contains("M  a.txt"), "{porcelain}");
    assert!(porcelain.contains("M  b.txt"), "{porcelain}");

    let unstaged = ws
        .unstage_git_files(Some(vec!["a.txt".into()]))
        .expect("unstage a");
    assert!(matches!(
        unstaged,
        GitStageOutcome::Applied {
            action: GitIndexActionKind::Unstage,
            undoable: false,
            ..
        }
    ));
    assert_eq!(ws.git_staging.rescan_requests(), rescans_before + 2);
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "a1\n");
    let porcelain = run_git(&repo, &["status", "--porcelain"]);
    assert!(porcelain.contains(" M a.txt"), "{porcelain}");
    assert!(porcelain.contains("M  b.txt"), "{porcelain}");
}

#[test]
fn stage_and_unstage_refuse_when_git_disabled_and_reject_directories() {
    let Some((_temp, repo, stores)) = setup_test_repo() else {
        return;
    };
    fs::write(repo.join("a.txt"), "a1\n").expect("write a1");

    let mut disabled = workspace_in_repo(&repo, &stores, false);
    assert!(disabled
        .stage_git_files(Some(vec!["a.txt".into()]), false)
        .is_err());
    assert!(disabled
        .unstage_git_files(Some(vec!["a.txt".into()]))
        .is_err());
    assert!(disabled.confirm_git_stage(true).is_err());

    let mut enabled = workspace_in_repo(&repo, &stores, true);
    let dir_err = enabled
        .stage_git_files(Some(vec!["subdir".into()]), false)
        .unwrap_err();
    assert!(
        dir_err.to_string().to_lowercase().contains("whole files"),
        "{dir_err}"
    );
}

#[test]
fn index_lock_is_reported_verbatim_and_not_deleted() {
    let Some((_temp, repo, stores)) = setup_test_repo() else {
        return;
    };
    fs::write(repo.join("a.txt"), "a1\n").expect("write a1");
    let lock = repo.join(".git/index.lock");
    fs::write(&lock, "locked").expect("write index.lock");

    let mut ws = workspace_in_repo(&repo, &stores, true);
    let err = ws
        .stage_git_files(Some(vec!["a.txt".into()]), false)
        .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("index.lock"), "{text}");
    assert!(text.contains("a.txt"), "{text}");
    assert!(lock.exists(), "Quickthorn must never delete index.lock");
}

#[test]
fn partial_batch_failure_rescans_and_reports_completed_and_affected_files() {
    let Some((_temp, repo, stores)) = setup_test_repo() else {
        return;
    };
    let mut ws = workspace_in_repo(&repo, &stores, true);
    let rescans_before = ws.git_staging.rescan_requests();

    struct FailSecondBatch;
    impl quickthorn_vcs::index::GitRunner for FailSecondBatch {
        fn run(
            &self,
            _root: &Path,
            args: &[&str],
            _allowed_exit: Option<i32>,
            _cancel: &AtomicBool,
        ) -> std::io::Result<Vec<u8>> {
            if args.contains(&"b.txt") {
                return Err(std::io::Error::other(
                    "fatal: Unable to create '.git/index.lock': File exists.",
                ));
            }
            Ok(Vec::new())
        }
    }

    let err = ws
        .execute_stage(
            &FailSecondBatch,
            repo.clone(),
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")],
            38,
        )
        .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("index.lock"), "{text}");
    assert!(text.contains("affected files: b.txt"), "{text}");
    assert!(text.contains("already staged: a.txt"), "{text}");
    assert_eq!(
        ws.git_staging.rescan_requests(),
        rescans_before + 1,
        "partial batch failure must trigger rescan for already-staged files"
    );
}

#[test]
fn staging_conflicted_file_is_refused_without_resolving_conflict() {
    let Some((_temp, repo, stores)) = setup_test_repo() else {
        return;
    };
    run_git(&repo, &["checkout", "-qb", "side"]);
    fs::write(repo.join("a.txt"), "side-version\n").expect("write side");
    run_git(&repo, &["commit", "-qam", "side"]);
    run_git(&repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("a.txt"), "main-version\n").expect("write main");
    run_git(&repo, &["commit", "-qam", "main"]);
    let mut merge_cmd = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            merge_cmd.env_remove(name);
        }
    }
    let merge = merge_cmd
        .current_dir(&repo)
        .args([
            "-c",
            "user.name=Quickthorn Test",
            "-c",
            "user.email=quickthorn@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "merge",
            "side",
        ])
        .output()
        .expect("merge");
    assert!(!merge.status.success(), "expected merge conflict");

    let mut ws = workspace_in_repo(&repo, &stores, true);
    let err = ws
        .stage_git_files(Some(vec!["a.txt".into()]), false)
        .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("conflicted"), "{text}");
    assert!(text.contains("a.txt"), "{text}");
    let status = quickthorn_vcs::scan(&repo, &AtomicBool::new(false)).expect("scan");
    assert!(
        status
            .changes
            .iter()
            .any(|c| c.path == Path::new("a.txt") && c.conflict),
        "conflict must remain unresolved"
    );
}
