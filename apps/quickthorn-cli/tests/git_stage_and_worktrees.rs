//! End-to-end product loop for `git-stage-and-worktrees` through `quickthorn-cli workspace`.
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
    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned()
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

fn parse_json_records(stdout: &str, prefix: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .map(|json| serde_json::from_str(json).expect("valid JSON record"))
        .collect()
}

#[test]
fn git_stage_confirm_unstage_and_worktrees_end_to_end() {
    // 0. `quickthorn-cli workspace --help` advertises the Git staging and worktree directives.
    let help_out = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--help"])
        .output()
        .expect("run quickthorn-cli workspace --help");
    assert!(help_out.status.success());
    let help = String::from_utf8_lossy(&help_out.stdout);
    for directive in [
        "git-stage [",
        "git-stage-confirm",
        "git-unstage [",
        "git-open-worktree",
        "query git-worktrees",
        "query git-stage-prompt",
    ] {
        assert!(
            help.contains(directive),
            "workspace --help should document `{directive}`"
        );
    }

    // 1. Set up a real temp repo with two modified files (`a.stage.txt`, `b.stage.txt`),
    //    a third file (`c.txt`), and a nested folder (`src/parser/mod.rs`).
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let stores = fixture.path().join("stores");
    fs::create_dir_all(repo.join("src/parser")).unwrap();
    fs::create_dir_all(&stores).unwrap();

    git(&repo, &["init", "-q", "-b", "main", "--template="]);
    fs::write(repo.join("a.stage.txt"), "a0\n").unwrap();
    fs::write(repo.join("b.stage.txt"), "b0\n").unwrap();
    fs::write(repo.join("c.txt"), "c0\n").unwrap();
    fs::write(repo.join("src/parser/mod.rs"), "pub fn parse() {}\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "initial"]);

    // Modify two files that will be marked in the ordinary pane and staged.
    fs::write(repo.join("a.stage.txt"), "a1-modified\n").unwrap();
    fs::write(repo.join("b.stage.txt"), "b1-modified\n").unwrap();

    // 2. Mark the two modified files in an ordinary pane and stage them via `quickthorn-cli workspace`.
    let stage_two_stdout = run_workspace_script(
        &repo,
        &stores,
        "exec select.pattern {\"pattern\":\"*.stage.txt\"}\n\
         query selection left\n\
         git-stage\n",
    );
    assert!(
        stage_two_stdout.contains("selection: a.stage.txt b.stage.txt"),
        "expected both modified files marked before staging:\n{stage_two_stdout}"
    );
    let stage_two_outcomes = parse_json_records(&stage_two_stdout, "git-index: ");
    assert_eq!(stage_two_outcomes.len(), 1);
    assert_eq!(stage_two_outcomes[0]["status"], "applied");
    assert_eq!(stage_two_outcomes[0]["undoable"], false);
    let stage_two_notice = stage_two_outcomes[0]["undo_notice"].as_str().unwrap_or("");
    assert!(
        stage_two_notice.contains("Quickthorn's file undo"),
        "stage result should state index changes are not part of Quickthorn's file undo: {stage_two_notice}"
    );
    let status_after_two = git(&repo, &["status", "--porcelain"]);
    assert!(
        status_after_two.contains("M  a.stage.txt") && status_after_two.contains("M  b.stage.txt"),
        "git status must show both files staged, got:\n{status_after_two}"
    );

    // 3. Edit, stage, and edit a third file (`c.txt` -> status `MM`), then stage it again:
    //    confirmation must appear and declining must leave the index unchanged.
    fs::write(repo.join("c.txt"), "c1-staged\n").unwrap();
    git(&repo, &["add", "--", "c.txt"]);
    fs::write(repo.join("c.txt"), "c2-unstaged\n").unwrap();

    let confirm_decline_stdout = run_workspace_script(
        &repo,
        &stores,
        "git-stage {\"paths\":[\"c.txt\"]}\n\
         query git-stage-prompt\n\
         git-stage-confirm false\n",
    );
    let decline_outcomes = parse_json_records(&confirm_decline_stdout, "git-index: ");
    assert_eq!(decline_outcomes.len(), 2, "{confirm_decline_stdout}");
    assert_eq!(decline_outcomes[0]["status"], "confirmation_required");
    let prompt = &decline_outcomes[0]["prompt"];
    assert_eq!(prompt["overwrite_files"], serde_json::json!(["c.txt"]));
    let prompt_msg = prompt["message"].as_str().unwrap_or("");
    assert!(
        prompt_msg.contains("replace") && prompt_msg.contains("staged version"),
        "prompt must explain staged version replacement: {prompt}"
    );
    assert!(
        prompt["undo_notice"]
            .as_str()
            .unwrap_or("")
            .contains("Quickthorn's file undo"),
        "prompt must explain index changes are not part of Quickthorn's file undo: {prompt}"
    );
    let prompts = parse_json_records(&confirm_decline_stdout, "git-stage-prompt: ");
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].is_object(), "pending prompt must be queryable");
    assert_eq!(decline_outcomes[1]["status"], "declined");
    assert_eq!(
        git(&repo, &["show", ":c.txt"]),
        "c1-staged",
        "declining confirmation must leave staged index unchanged"
    );
    assert_eq!(
        git(&repo, &["status", "--porcelain", "--", "c.txt"]),
        "MM c.txt"
    );

    // Confirming replaces the staged blob with the working-tree version.
    let confirm_accept_stdout = run_workspace_script(
        &repo,
        &stores,
        "git-stage {\"paths\":[\"c.txt\"]}\n\
         git-stage-confirm true\n",
    );
    let accept_outcomes = parse_json_records(&confirm_accept_stdout, "git-index: ");
    assert_eq!(accept_outcomes.len(), 2, "{confirm_accept_stdout}");
    assert_eq!(accept_outcomes[1]["status"], "applied");
    assert_eq!(git(&repo, &["show", ":c.txt"]), "c2-unstaged");
    assert_eq!(
        git(&repo, &["status", "--porcelain", "--", "c.txt"]),
        "M  c.txt"
    );

    // 4. Unstage one file (`a.stage.txt`) and assert index unstaged while working tree stays intact.
    let unstage_stdout = run_workspace_script(
        &repo,
        &stores,
        "git-unstage {\"paths\":[\"a.stage.txt\"]}\n",
    );
    let unstage_outcomes = parse_json_records(&unstage_stdout, "git-index: ");
    assert_eq!(unstage_outcomes.len(), 1, "{unstage_stdout}");
    assert_eq!(unstage_outcomes[0]["status"], "applied");
    assert_eq!(unstage_outcomes[0]["undoable"], false);
    assert!(
        unstage_outcomes[0]["undo_notice"]
            .as_str()
            .unwrap_or("")
            .contains("Quickthorn's file undo"),
        "unstage result should state index changes are not part of Quickthorn's file undo"
    );
    assert_eq!(
        git(&repo, &["status", "--porcelain", "--", "a.stage.txt"]),
        " M a.stage.txt"
    );
    assert_eq!(
        fs::read_to_string(repo.join("a.stage.txt")).unwrap(),
        "a1-modified\n"
    );

    // 5. Add a linked worktree, open it from a nested folder (`src/parser`), and assert:
    //    - worktrees appear in `query git-worktrees` and `query locations`
    //    - opposite pane lands on the same relative folder (`src/parser`)
    //    - neither worktree changes branch
    let linked = fixture.path().join("wt-feature");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature/wt",
            linked.to_str().unwrap(),
        ],
    );
    let nested_dir = repo.join("src/parser");
    let nested_vpath =
        quickthorn_vfs::VPath::from_os_path(&nested_dir.canonicalize().unwrap()).unwrap();
    let nested_json = serde_json::to_string(&nested_vpath.display()).unwrap();
    let linked_str = linked.to_string_lossy().into_owned();
    let open_same_folder_stdout = run_workspace_script(
        &repo,
        &stores,
        &format!(
            "navigate {nested_json}\n\
             query git-worktrees\n\
             exec locations.list {{\"refresh\":true}}\n\
             query locations\n\
             git-open-worktree {linked_str}\n\
             query window right\n"
        ),
    );
    let wt_answers = parse_json_records(&open_same_folder_stdout, "git-worktrees: ");
    assert_eq!(wt_answers.len(), 1);
    assert_eq!(
        wt_answers[0]["Ready"]["worktrees"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let loc_records = parse_json_records(&open_same_folder_stdout, "location: ");
    assert!(
        loc_records.iter().any(|loc| loc["kind"] == "GitWorktree"
            && loc["label"].as_str().unwrap_or("").contains("feature/wt")),
        "expected linked worktree in location picker:\n{open_same_folder_stdout}"
    );

    let opened_same = parse_json_records(&open_same_folder_stdout, "git-worktree-opened: ");
    assert_eq!(opened_same.len(), 1, "{open_same_folder_stdout}");
    assert_eq!(opened_same[0]["side"], "right");
    assert_eq!(opened_same[0]["fell_back_to_root"], false);
    assert_eq!(opened_same[0]["relative_folder"], "src/parser");
    assert!(
        opened_same[0]["worktree_root"]
            .as_str()
            .unwrap_or("")
            .contains("wt-feature")
            && opened_same[0]["opened_path"]
                .as_str()
                .unwrap_or("")
                .contains("wt-feature"),
        "opposite pane must open inside the linked worktree, not main repo: {}",
        opened_same[0]
    );
    assert!(
        open_same_folder_stdout.contains("mod.rs\t"),
        "opposite pane should list files inside linked worktree's src/parser:\n{open_same_folder_stdout}"
    );
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    assert_eq!(git(&linked, &["branch", "--show-current"]), "feature/wt");

    // 6. Remove `src/parser` in the linked worktree and open again -> visible root fallback.
    fs::remove_dir_all(linked.join("src")).unwrap();
    let fallback_stdout = run_workspace_script(
        &repo,
        &stores,
        &format!(
            "navigate {nested_json}\n\
             git-open-worktree {linked_str}\n\
             query window right\n"
        ),
    );
    let opened_fallback = parse_json_records(&fallback_stdout, "git-worktree-opened: ");
    assert_eq!(opened_fallback.len(), 1, "{fallback_stdout}");
    assert_eq!(opened_fallback[0]["fell_back_to_root"], true);
    assert!(
        opened_fallback[0]["opened_path"]
            .as_str()
            .unwrap_or("")
            .contains("wt-feature"),
        "fallback must open the linked worktree root, not main repo: {}",
        opened_fallback[0]
    );
    let fallback_msg = opened_fallback[0]["message"].as_str().unwrap_or("");
    assert!(
        fallback_msg.contains("src/parser") && fallback_msg.contains("worktree root"),
        "expected visible root fallback notice, got: {fallback_msg}"
    );
    assert!(
        fallback_stdout.contains("a.stage.txt\t"),
        "opposite pane should fall back to linked worktree root:\n{fallback_stdout}"
    );

    // 7. Delete the linked worktree folder on disk -> reported as missing and refused when opened.
    fs::remove_dir_all(&linked).unwrap();
    let linked_json = serde_json::json!({ "path": linked_str }).to_string();
    let missing_stdout = run_workspace_script(
        &repo,
        &stores,
        &format!(
            "query git-worktrees\n\
             exec-refused git.open_worktree {linked_json}\n"
        ),
    );
    let missing_answers = parse_json_records(&missing_stdout, "git-worktrees: ");
    let wt_list = missing_answers[0]["Ready"]["worktrees"].as_array().unwrap();
    assert!(
        wt_list
            .iter()
            .any(|wt| wt["missing"] == true && wt["can_open"] == false),
        "deleted worktree must be marked missing and non-openable:\n{missing_stdout}"
    );
    assert!(
        missing_stdout.contains("refused: "),
        "opening a missing worktree must be refused:\n{missing_stdout}"
    );
}
