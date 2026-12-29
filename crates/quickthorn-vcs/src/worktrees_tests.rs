use super::*;
use std::cell::RefCell;

struct FakeWorktreeRunner {
    calls: RefCell<Vec<Vec<String>>>,
    output: Vec<u8>,
}

impl FakeWorktreeRunner {
    fn new(output: &[u8]) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            output: output.to_vec(),
        }
    }
}

impl GitRunner for FakeWorktreeRunner {
    fn run(
        &self,
        _root: &Path,
        args: &[&str],
        _allowed_exit: Option<i32>,
        _cancel: &AtomicBool,
    ) -> io::Result<Vec<u8>> {
        self.calls
            .borrow_mut()
            .push(args.iter().map(|s| (*s).to_owned()).collect());
        Ok(self.output.clone())
    }
}

#[test]
fn parses_main_linked_locked_prunable_detached_bare_and_missing_worktrees() {
    let porcelain = concat!(
        "worktree /repos/app\0",
        "HEAD 1111111111111111111111111111111111111111\0",
        "branch refs/heads/main\0",
        "\0",
        "worktree /repos/app-feature\0",
        "HEAD 2222222222222222222222222222222222222222\0",
        "branch refs/heads/feat/worktrees\0",
        "locked on removable disk\0",
        "\0",
        "worktree /repos/app-detached\0",
        "HEAD 3333333333333333333333333333333333333333\0",
        "detached\0",
        "locked\0",
        "\0",
        "worktree /repos/app-gone\0",
        "HEAD 4444444444444444444444444444444444444444\0",
        "branch refs/heads/old\0",
        "prunable gitdir file points to non-existent location\0",
        "\0",
    );
    let runner = FakeWorktreeRunner::new(porcelain.as_bytes());
    let cancel = AtomicBool::new(false);
    let entries = list_worktrees_with_runner(
        &runner,
        Path::new("/repos/app"),
        |path| path != Path::new("/repos/app-gone"),
        &cancel,
    )
    .unwrap();

    assert_eq!(
        *runner.calls.borrow(),
        vec![vec!["worktree", "list", "--porcelain", "-z"]]
    );
    assert_eq!(entries.len(), 4);

    // 1. Main worktree
    assert!(entries[0].is_main);
    assert_eq!(entries[0].path, Path::new("/repos/app"));
    assert_eq!(entries[0].branch.as_deref(), Some("main"));
    assert!(!entries[0].detached);
    assert!(entries[0].locked.is_none());
    assert!(entries[0].prunable.is_none());
    assert!(!entries[0].missing);
    assert!(entries[0].can_open());

    // 2. Linked + locked with reason
    assert!(!entries[1].is_main);
    assert_eq!(entries[1].branch.as_deref(), Some("feat/worktrees"));
    assert_eq!(entries[1].locked.as_deref(), Some("on removable disk"));
    assert!(!entries[1].missing);
    assert!(entries[1].can_open());

    // 3. Linked + detached + locked without reason
    assert!(!entries[2].is_main);
    assert!(entries[2].detached);
    assert_eq!(entries[2].branch, None);
    assert_eq!(entries[2].locked.as_deref(), Some(""));
    assert!(entries[2].can_open());

    // 4. Prunable + missing path -> cannot be opened
    assert!(!entries[3].is_main);
    assert_eq!(
        entries[3].prunable.as_deref(),
        Some("gitdir file points to non-existent location")
    );
    assert!(entries[3].missing);
    assert!(!entries[3].can_open());
}

#[test]
fn resolves_same_relative_folder_and_falls_back_to_root_when_absent() {
    let target = WorktreeEntry {
        path: PathBuf::from("/repos/linked"),
        head: Some("2222222222222222222222222222222222222222".into()),
        branch: Some("feat".into()),
        detached: false,
        bare: false,
        is_main: false,
        locked: None,
        prunable: None,
        missing: false,
    };

    // Case 1: relative folder `src/parser` exists in target worktree.
    let same = resolve_sibling_folder(
        Path::new("/repos/main"),
        Path::new("/repos/main/src/parser"),
        &target,
        |path| path == Path::new("/repos/linked") || path == Path::new("/repos/linked/src/parser"),
    )
    .unwrap();
    assert_eq!(same.path, Path::new("/repos/linked/src/parser"));
    assert_eq!(same.relative_folder, Path::new("src/parser"));
    assert!(!same.fell_back_to_root);

    // Case 2: `src/parser` does not exist in target -> fallback to worktree root.
    let fallback = resolve_sibling_folder(
        Path::new("/repos/main"),
        Path::new("/repos/main/src/parser"),
        &target,
        |path| path == Path::new("/repos/linked"),
    )
    .unwrap();
    assert_eq!(fallback.path, Path::new("/repos/linked"));
    assert_eq!(fallback.relative_folder, Path::new("src/parser"));
    assert!(fallback.fell_back_to_root);

    // Case 3: already at root -> no fallback reported.
    let at_root = resolve_sibling_folder(
        Path::new("/repos/main"),
        Path::new("/repos/main"),
        &target,
        |path| path == Path::new("/repos/linked"),
    )
    .unwrap();
    assert_eq!(at_root.path, Path::new("/repos/linked"));
    assert!(!at_root.fell_back_to_root);
}

#[test]
fn missing_and_bare_worktrees_are_refused() {
    let missing = WorktreeEntry {
        path: PathBuf::from("/repos/gone"),
        head: None,
        branch: Some("gone".into()),
        detached: false,
        bare: false,
        is_main: false,
        locked: None,
        prunable: Some("missing".into()),
        missing: true,
    };
    assert!(matches!(
        resolve_sibling_folder(
            Path::new("/repos/main"),
            Path::new("/repos/main"),
            &missing,
            |_| false
        ),
        Err(WorktreeOpenError::Missing(_))
    ));

    let bare = WorktreeEntry {
        path: PathBuf::from("/repos/bare.git"),
        head: None,
        branch: None,
        detached: false,
        bare: true,
        is_main: true,
        locked: None,
        prunable: None,
        missing: false,
    };
    assert!(!bare.can_open());
    assert!(matches!(
        resolve_sibling_folder(
            Path::new("/repos/main"),
            Path::new("/repos/main"),
            &bare,
            |_| true
        ),
        Err(WorktreeOpenError::Bare(_))
    ));
}

#[test]
fn real_git_lists_main_and_linked_worktrees_and_detects_missing() {
    let Some(repo) = crate::git_test_repo::Repo::new() else {
        return;
    };
    repo.write("src/parser/mod.rs", "pub fn parse() {}\n");
    repo.git(&["add", "."]);
    repo.commit("initial");

    let linked = repo.root.with_file_name(format!(
        "{}-linked",
        repo.root.file_name().unwrap().to_string_lossy()
    ));
    let linked_str = linked.to_string_lossy().into_owned();
    repo.git(&["worktree", "add", "-q", "-b", "sibling", &linked_str]);

    let cancel = AtomicBool::new(false);
    let listed = list_worktrees(&repo.root, &cancel).unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed[0].is_main);
    assert!(!listed[1].is_main);
    assert_eq!(listed[1].branch.as_deref(), Some("sibling"));
    assert!(!listed[1].missing);

    // Same relative folder exists in linked worktree.
    let target = resolve_sibling_folder(
        &repo.root,
        &repo.root.join("src/parser"),
        &listed[1],
        Path::is_dir,
    )
    .unwrap();
    assert!(!target.fell_back_to_root);
    assert!(target.path.ends_with(Path::new("src/parser")));

    // Remove the folder in linked worktree -> falls back to root.
    std::fs::remove_dir_all(linked.join("src")).unwrap();
    let fallback = resolve_sibling_folder(
        &repo.root,
        &repo.root.join("src/parser"),
        &listed[1],
        Path::is_dir,
    )
    .unwrap();
    assert!(fallback.fell_back_to_root);

    // Remove the linked worktree directory -> reported missing and cannot open.
    std::fs::remove_dir_all(&linked).unwrap();
    let listed_missing = list_worktrees(&repo.root, &cancel).unwrap();
    assert!(listed_missing[1].missing);
    assert!(!listed_missing[1].can_open());
}
