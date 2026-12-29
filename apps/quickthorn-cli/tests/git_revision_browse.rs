//! End-to-end product loop for `git-revision-browse` through `quickthorn-cli workspace`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn git(dir: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(name);
        }
    }
    let output = cmd
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=t@example.invalid",
        ])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn run_workspace_script(root: &Path, stores: &Path, script: &str) -> String {
    let settings = stores.join("settings.toml");
    if !settings.exists() {
        fs::write(&settings, "version = 1\n[vcs]\ngit = true\n").unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
        .arg(root)
        .arg("--session-store")
        .arg(stores.join("session.toml"))
        .arg("--connections-store")
        .arg(stores.join("connections.toml"))
        .arg("--settings-store")
        .arg(&settings)
        .arg("--hotlist-store")
        .arg(stores.join("hotlist.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn quickthorn-cli workspace");
    write!(child.stdin.take().unwrap(), "{script}").unwrap();
    let output = child
        .wait_with_output()
        .expect("wait quickthorn-cli workspace");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "quickthorn-cli workspace failed.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stdout
}

#[test]
fn git_revision_browse_compare_copy_out_and_refuse_writes_end_to_end() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let scratch = fixture.path().join("scratch");
    let stores = fixture.path().join("stores");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&scratch).unwrap();
    fs::write(scratch.join("local.txt"), "from disk\n").unwrap();
    fs::create_dir_all(&stores).unwrap();

    git(&repo, &["init", "-q", "-b", "main", "--template="]);
    fs::write(repo.join("same.txt"), "unchanged content\n").unwrap();
    fs::write(repo.join("changed.txt"), "version one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "commit v1"]);
    git(&repo, &["tag", "v1"]);

    fs::write(repo.join("changed.txt"), "version two with edits\n").unwrap();
    fs::write(repo.join("added.txt"), "brand new in v2\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "commit v2"]);
    git(&repo, &["tag", "v2"]);

    let scratch_vpath =
        quickthorn_vfs::VPath::from_os_path(&scratch.canonicalize().unwrap()).unwrap();
    let scratch_json = serde_json::to_string(&scratch_vpath.display()).unwrap();

    // 1. Discover refs, open v1 (left) and v2 (right), run Directory Compare,
    //    verify read-only header, copy `changed.txt` out of v1 to scratch, and
    //    verify all writes into the revision pane are refused.
    let script = format!(
        "query git-revisions\n\
         git-open-revision {{\"rev\":\"v1\",\"side\":\"left\"}}\n\
         query pane-chrome left\n\
         git-open-revision {{\"rev\":\"v2\",\"side\":\"right\"}}\n\
         compare-dirs\n\
         query selection left\n\
         query selection right\n\
         exec panel.switch\n\
         navigate {scratch_json}\n\
         exec panel.switch\n\
         exec file.copy\n\
         exec-refused file.delete_permanent {{\"confirmed\":true}}\n\
         exec-refused file.mkdir {{\"name\":\"nope\"}}\n\
         exec-refused file.rename {{\"name\":\"renamed.txt\"}}\n\
         exec panel.switch\n\
         exec select.all\n\
         exec-refused file.copy\n"
    );
    let stdout = run_workspace_script(&repo, &stores, &script);

    // `query git-revisions` reports both tags.
    let rev_line = stdout
        .lines()
        .find(|line| line.starts_with("git-revisions: "))
        .expect("missing git-revisions output");
    assert!(
        rev_line.contains("\"v1\"") && rev_line.contains("\"v2\""),
        "{rev_line}"
    );

    // `query pane-chrome left` exposes provider_kind GitRevision and read_only header.
    let chrome_line = stdout
        .lines()
        .find(|line| line.starts_with("pane-chrome: "))
        .expect("missing pane-chrome output");
    assert!(
        chrome_line.contains("\"GitRevision\"")
            && chrome_line.contains("\"requested_ref\":\"v1\"")
            && chrome_line.contains("\"read_only\":true"),
        "{chrome_line}"
    );

    // Directory Compare marks ONLY the changed and added files, NOT `same.txt`.
    let selections: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("selection: "))
        .collect();
    assert_eq!(
        selections,
        ["changed.txt", "added.txt changed.txt"],
        "Directory Compare should mark changed.txt in both panes and added.txt on the right:\n{stdout}"
    );

    // Copied file on disk matches exact `v1` blob bytes.
    let copied = fs::read_to_string(scratch.join("changed.txt"))
        .expect("changed.txt should be copied out of v1 into scratch");
    assert_eq!(copied, "version one\n");

    // All 4 refused write attempts must cite read-only.
    let refused: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("refused: "))
        .collect();
    assert_eq!(refused.len(), 4, "expected 4 refused writes:\n{stdout}");
    for line in &refused {
        assert!(
            line.to_ascii_lowercase().contains("read-only"),
            "refusal should explain read-only revision: {line}"
        );
    }

    // Comparing a revision pane against disk surfaces the non-fatal notice.
    let stores_notice = fixture.path().join("stores_notice");
    fs::create_dir_all(&stores_notice).unwrap();
    let notice_stdout = run_workspace_script(
        &repo,
        &stores_notice,
        "git-open-revision v1\n\
         compare-dirs\n\
         query-api \"Workspace\"\n",
    );
    assert!(
        notice_stdout.contains("Directory Sync"),
        "comparing revision vs disk should set compare_notice:\n{notice_stdout}"
    );
}

#[test]
fn open_branch_stays_pinned_after_branch_advances() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let stores = fixture.path().join("stores");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&stores).unwrap();

    git(&repo, &["init", "-q", "-b", "main", "--template="]);
    fs::write(repo.join("original.txt"), "before advance\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "first commit"]);
    let pinned_oid = git(&repo, &["rev-parse", "HEAD"]);

    // Session 1: open branch `main` (defaults to opposite pane = right) and flush session.
    let open_out = run_workspace_script(
        &repo,
        &stores,
        "git-open-revision main\n\
         query pane-chrome right\n\
         flush-session\n",
    );
    assert!(
        open_out.contains(&pinned_oid),
        "opposite pane should resolve main to {pinned_oid}:\n{open_out}"
    );

    // Advance `main` with a new commit containing `after-advance.txt`.
    fs::write(repo.join("after-advance.txt"), "later commit\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "second commit"]);
    let new_oid = git(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(new_oid, pinned_oid);

    // Session 2: restore the saved session and verify the open branch route
    // stays pinned to `pinned_oid` and does NOT list `after-advance.txt`.
    let restored_out = run_workspace_script(
        &repo,
        &stores,
        "query pane-chrome right\n\
         query window right\n",
    );
    assert!(
        restored_out.contains(&pinned_oid),
        "restored branch tab must stay pinned to original commit {pinned_oid}:\n{restored_out}"
    );
    assert!(
        restored_out.contains("original.txt") && !restored_out.contains("after-advance.txt"),
        "restored branch tab must show original tree, not new commit:\n{restored_out}"
    );
}
