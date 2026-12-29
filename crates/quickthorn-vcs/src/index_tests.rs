use super::*;
use std::cell::RefCell;

type Handler = Box<dyn Fn(&Path, &[String], Option<i32>) -> io::Result<Vec<u8>>>;

struct FakeRunner {
    calls: RefCell<Vec<Vec<String>>>,
    handler: Handler,
}

impl FakeRunner {
    fn new(
        handler: impl Fn(&Path, &[String], Option<i32>) -> io::Result<Vec<u8>> + 'static,
    ) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            handler: Box::new(handler),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.borrow().clone()
    }
}

impl GitRunner for FakeRunner {
    fn run(
        &self,
        root: &Path,
        args: &[&str],
        allowed_exit: Option<i32>,
        _cancel: &AtomicBool,
    ) -> io::Result<Vec<u8>> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        self.calls.borrow_mut().push(owned.clone());
        (self.handler)(root, &owned, allowed_exit)
    }
}

#[test]
fn stage_batches_paths_within_budget_and_uses_literal_pathspecs() {
    let runner = FakeRunner::new(|_, _, _| Ok(Vec::new()));
    let cancel = AtomicBool::new(false);
    let paths = vec![
        PathBuf::from("src/alpha.rs"),
        PathBuf::from("src/beta.rs"),
        PathBuf::from("src/gamma.rs"),
        PathBuf::from("-dash-name.txt"),
        PathBuf::from("src/alpha.rs"),
    ];
    let summary =
        stage_paths_with_runner(&runner, Path::new("/repo"), &paths, 64, &cancel).unwrap();
    assert_eq!(summary.files.len(), 4);
    assert!(
        summary.batches >= 2,
        "expected multiple batches, got {}",
        summary.batches
    );
    assert!(!summary.used_unborn_rm);

    let calls = runner.calls();
    assert_eq!(calls.len(), summary.batches);
    let mut seen = Vec::new();
    for call in &calls {
        assert_eq!(call[0], "--literal-pathspecs");
        assert_eq!(call[1], "add");
        assert_eq!(call[2], "--");
        assert!(call.len() >= 4);
        seen.extend(call[3..].iter().cloned());
    }
    assert_eq!(
        seen,
        vec![
            "src/alpha.rs",
            "src/beta.rs",
            "src/gamma.rs",
            "-dash-name.txt"
        ]
    );
}

#[test]
fn unstage_uses_restore_staged_when_head_exists() {
    let runner = FakeRunner::new(|_, args, _| {
        if args.first().map(String::as_str) == Some("rev-parse") {
            return Ok(b"0123456789abcdef0123456789abcdef01234567\n".to_vec());
        }
        Ok(Vec::new())
    });
    let cancel = AtomicBool::new(false);
    let paths = vec![PathBuf::from("a.rs"), PathBuf::from("dir/b.rs")];
    let summary =
        unstage_paths_with_runner(&runner, Path::new("/repo"), &paths, 1024, &cancel).unwrap();
    assert_eq!(summary.batches, 1);
    assert!(!summary.used_unborn_rm);
    let calls = runner.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0],
        vec!["rev-parse", "--verify", "-q", "HEAD^{commit}"]
    );
    assert_eq!(
        calls[1],
        vec![
            "--literal-pathspecs",
            "restore",
            "--staged",
            "--",
            "a.rs",
            "dir/b.rs"
        ]
    );
}

#[test]
fn unstage_uses_rm_cached_on_unborn_head() {
    let runner = FakeRunner::new(|_, args, allowed| {
        if args.first().map(String::as_str) == Some("rev-parse") {
            assert_eq!(allowed, Some(1));
            return Ok(Vec::new());
        }
        Ok(Vec::new())
    });
    let cancel = AtomicBool::new(false);
    let paths = vec![PathBuf::from("first.txt"), PathBuf::from("second.txt")];
    let summary =
        unstage_paths_with_runner(&runner, Path::new("/repo"), &paths, 1024, &cancel).unwrap();
    assert!(summary.used_unborn_rm);
    assert_eq!(summary.batches, 1);
    let calls = runner.calls();
    assert_eq!(
        calls[1],
        vec![
            "--literal-pathspecs",
            "rm",
            "--cached",
            "-f",
            "--",
            "first.txt",
            "second.txt"
        ]
    );
}

#[test]
fn index_lock_error_is_reported_verbatim_without_retry_or_further_batches() {
    let lock_msg = "fatal: Unable to create '/repo/.git/index.lock': File exists.";
    let runner = FakeRunner::new(move |_, args, _| {
        if args.iter().any(|a| a == "second.rs") {
            return Err(io::Error::other(lock_msg));
        }
        Ok(Vec::new())
    });
    let cancel = AtomicBool::new(false);
    let paths = vec![
        PathBuf::from("first.rs"),
        PathBuf::from("second.rs"),
        PathBuf::from("third.rs"),
    ];
    let err =
        stage_paths_with_runner(&runner, Path::new("/repo"), &paths, 40, &cancel).unwrap_err();
    assert_eq!(err.message, lock_msg);
    assert_eq!(err.affected_files, vec![PathBuf::from("second.rs")]);
    assert_eq!(err.completed_files, vec![PathBuf::from("first.rs")]);
    assert!(err.to_string().contains("second.rs"));
    assert!(err.to_string().contains("first.rs"));
    assert_eq!(runner.calls().len(), 2);
}

#[test]
fn conflict_error_on_unstage_is_reported_verbatim_with_affected_files() {
    let conflict_msg = "error: path 'conflicted.rs' is unmerged";
    let runner = FakeRunner::new(move |_, args, _| {
        if args.first().map(String::as_str) == Some("rev-parse") {
            return Ok(b"0123456789abcdef0123456789abcdef01234567\n".to_vec());
        }
        Err(io::Error::other(conflict_msg))
    });
    let cancel = AtomicBool::new(false);
    let paths = vec![PathBuf::from("conflicted.rs")];
    let err =
        unstage_paths_with_runner(&runner, Path::new("/repo"), &paths, 1024, &cancel).unwrap_err();
    assert_eq!(err.message, conflict_msg);
    assert_eq!(err.affected_files, vec![PathBuf::from("conflicted.rs")]);
    assert!(err.to_string().contains("conflicted.rs"));
    assert_eq!(runner.calls().len(), 2);
}

#[test]
fn has_staged_and_unstaged_detects_mixed_rows_only() {
    let row = |markers: [u8; 2], conflict: bool| Change {
        path: PathBuf::from("file.rs"),
        original: None,
        markers,
        conflict,
        can_jump: true,
    };
    assert!(has_staged_and_unstaged(&row(*b"MM", false)));
    assert!(has_staged_and_unstaged(&row(*b"AM", false)));
    assert!(has_staged_and_unstaged(&row(*b"MD", false)));
    assert!(has_staged_and_unstaged(&row(*b"RM", false)));
    assert!(!has_staged_and_unstaged(&row(*b"M.", false)));
    assert!(!has_staged_and_unstaged(&row(*b".M", false)));
    assert!(!has_staged_and_unstaged(&row(*b"A.", false)));
    assert!(!has_staged_and_unstaged(&row(*b"??", false)));
    assert!(!has_staged_and_unstaged(&row(*b"!!", false)));
    assert!(!has_staged_and_unstaged(&row(*b"UU", true)));
}

#[test]
fn empty_or_invalid_paths_are_rejected_without_running_git() {
    let runner = FakeRunner::new(|_, _, _| Ok(Vec::new()));
    let cancel = AtomicBool::new(false);
    assert!(stage_paths_with_runner(&runner, Path::new("/repo"), &[], 1024, &cancel).is_err());
    assert!(stage_paths_with_runner(
        &runner,
        Path::new("/repo"),
        &[PathBuf::from("../escape.rs")],
        1024,
        &cancel
    )
    .is_err());
    assert!(runner.calls().is_empty());
}

#[test]
fn real_git_stage_and_unstage_including_unborn_head() {
    let Some(repo) = crate::git_test_repo::Repo::new() else {
        return;
    };
    repo.write("hello.txt", "v1\n");
    let cancel = AtomicBool::new(false);

    let staged = stage_paths(&repo.root, &[PathBuf::from("hello.txt")], &cancel).unwrap();
    assert_eq!(staged.batches, 1);
    let status = crate::scan(&repo.root, &cancel).unwrap();
    assert_eq!(status.changes.len(), 1);
    assert_eq!(status.changes[0].markers, *b"A.");

    let unstaged = unstage_paths(&repo.root, &[PathBuf::from("hello.txt")], &cancel).unwrap();
    assert!(unstaged.used_unborn_rm);
    assert_eq!(
        std::fs::read_to_string(repo.root.join("hello.txt")).unwrap(),
        "v1\n"
    );
    let status = crate::scan(&repo.root, &cancel).unwrap();
    assert_eq!(status.changes[0].markers, *b"??");

    // Unborn HEAD `AM` case: stage then edit, then unstage must succeed and
    // preserve the working-tree edits on disk.
    stage_paths(&repo.root, &[PathBuf::from("hello.txt")], &cancel).unwrap();
    repo.write("hello.txt", "v1-edited-after-stage\n");
    let status = crate::scan(&repo.root, &cancel).unwrap();
    assert_eq!(status.changes[0].markers, *b"AM");
    let unstaged_am = unstage_paths(&repo.root, &[PathBuf::from("hello.txt")], &cancel).unwrap();
    assert!(unstaged_am.used_unborn_rm);
    assert_eq!(
        std::fs::read_to_string(repo.root.join("hello.txt")).unwrap(),
        "v1-edited-after-stage\n"
    );
    let status = crate::scan(&repo.root, &cancel).unwrap();
    assert_eq!(status.changes[0].markers, *b"??");

    stage_paths(&repo.root, &[PathBuf::from("hello.txt")], &cancel).unwrap();
    repo.commit("initial");
    repo.write("hello.txt", "v2\n");
    stage_paths(&repo.root, &[PathBuf::from("hello.txt")], &cancel).unwrap();
    let unstaged = unstage_paths(&repo.root, &[PathBuf::from("hello.txt")], &cancel).unwrap();
    assert!(!unstaged.used_unborn_rm);
    assert_eq!(
        std::fs::read_to_string(repo.root.join("hello.txt")).unwrap(),
        "v2\n"
    );
    let status = crate::scan(&repo.root, &cancel).unwrap();
    assert_eq!(status.changes[0].markers, *b".M");
}
