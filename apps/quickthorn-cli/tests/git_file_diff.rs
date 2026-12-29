//! git-quick-view-diff 4.1: the staged/unstaged diffs, file history and blame
//! driven through `quickthorn-cli workspace`, and refused without running Git when
//! Git integration is off.
#![allow(clippy::unwrap_used)]

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

fn git(root: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command
        .current_dir(root)
        .args([
            "-c",
            "user.name=Quickthorn",
            "-c",
            "user.email=quickthorn@example.test",
        ])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Workspace {
    child: Child,
    input: ChildStdin,
    rows: Receiver<String>,
}

impl Workspace {
    fn start(root: &Path, stores: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.args(["workspace", "--root"]).arg(root);
        for (flag, name) in [
            ("--session-store", "session.toml"),
            ("--settings-store", "settings.toml"),
            ("--connections-store", "connections.toml"),
            ("--hotlist-store", "hotlist.toml"),
            ("--suggestions-store", "suggestions.toml"),
            ("--saved-searches-store", "searches.json"),
        ] {
            command.arg(flag).arg(stores.join(name));
        }
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command.env("GIT_TRACE", stores.join("git-trace.log"));
        let mut child = command
            .args(["--no-auto-reconnect", "--fake-credentials"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, rows) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            input: child.stdin.take().unwrap(),
            child,
            rows,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.input, "{line}").unwrap();
        self.input.flush().unwrap();
    }

    fn query(&mut self, query: Value) -> Value {
        self.send(&format!("query-api {query}"));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let line = self
                .rows
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if let Some(result) = line.strip_prefix("result: ") {
                return serde_json::from_str(result).unwrap();
            }
        }
    }

    /// Re-asks `query` until `done` holds for its answer.
    fn settle(&mut self, query: Value, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let answer = self.query(query.clone());
            if done(&answer) {
                return answer;
            }
            assert!(Instant::now() < deadline, "never settled: {answer}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn diff(&mut self) -> Value {
        self.settle(json!({"DiffWindow":{"offset":0,"len":50}}), |answer| {
            answer["DiffWindow"]["status"] != "comparing"
        })["DiffWindow"]
            .clone()
    }

    fn finish(mut self) {
        self.send("quit");
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// `(left, right)` texts of the window's rows, `None` for an absent side.
fn rows(diff: &Value) -> Vec<(Option<String>, Option<String>)> {
    let side = |line: &Value| line["text"].as_str().map(str::to_owned);
    diff["window"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (side(&row["left"]), side(&row["right"])))
        .collect()
}

fn text(value: &str) -> Option<String> {
    Some(value.to_owned())
}

#[test]
fn workspace_git_diffs_history_and_blame_follow_the_repository() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let stores = fixture.path().join("stores");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&stores).unwrap();
    git(&repo, &["init", "-q", "--template=", "-b", "main"]);
    git(&repo, &["config", "core.hooksPath", ".git/no-hooks"]);
    std::fs::write(repo.join("notes.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(repo.join("old name.txt"), "alpha\nbeta\ngamma\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "create files"]);
    let first = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["mv", "old name.txt", "new name.txt"]);
    std::fs::write(repo.join("notes.txt"), "one\nTWO\nthree\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "rename and shout"]);
    let second = git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join("notes.txt"), "one\nTWO\nthree\nstaged\n").unwrap();
    std::fs::write(repo.join("added.txt"), "new\n").unwrap();
    git(&repo, &["add", "notes.txt", "added.txt"]);
    std::fs::write(
        repo.join("notes.txt"),
        "one\nTWO\nthree\nstaged\nunstaged\n",
    )
    .unwrap();

    let native = |name: &str| {
        quickthorn_vfs::VPath::from_os_path(&repo.join(name))
            .unwrap()
            .display()
    };
    let history_of = |name: &str| json!({"OpenGitFileHistory":{"path":native(name)}});
    let blame_of = |name: &str| json!({"BlameGitFile":{"path":native(name),"start":1,"end":3}});
    let refused = [
        json!({"DiffGitChange":{"generation":1,"index":0,"kind":"staged"}}),
        json!({"SetQuickViewGitDiff":{"kind":"unstaged"}}),
        history_of("new name.txt"),
        json!({"DiffGitHistoryCommit":{"generation":1,"index":0}}),
        blame_of("notes.txt"),
        json!({"Execute":{"id":"git.quick_view_diff","args":null}}),
        json!({"Execute":{"id":"git.file_history","args":null}}),
        json!("LoadMoreGitFileHistory"),
        json!({"ViewGitHistoryCommit":{"generation":1,"index":0}}),
    ];

    // Git is off by default: every command is refused and Git never runs.
    let mut workspace = Workspace::start(&repo, &stores);
    for command in &refused {
        workspace.send(&format!("command-refused {command}"));
    }
    assert_eq!(
        workspace.query(json!({"GitFileHistory":{"offset":0,"limit":50}}))["GitFileHistory"],
        "Disabled"
    );
    assert_eq!(workspace.query(json!("GitBlame"))["GitBlame"], "Disabled");
    assert!(!stores.join("git-trace.log").exists());

    workspace.send(r#"command {"SetGitEnabled":{"enabled":true}}"#);
    workspace.send(r#"command {"OpenGitChanges":{"pane":"left"}}"#);
    let page = workspace.settle(json!({"GitChanges":{"offset":0,"limit":10}}), |answer| {
        answer["GitChanges"]["Ready"].is_object()
            && answer["GitChanges"]["Ready"]["refreshing"] != true
    })["GitChanges"]["Ready"]
        .clone();
    let generation = page["generation"].clone();
    let row = |name: &str| {
        page["rows"]
            .as_array()
            .unwrap()
            .iter()
            .position(|row| row["path"] == name)
            .unwrap()
    };

    // Partially staged: HEAD→index adds "staged", index→disk adds "unstaged".
    let notes = row("notes.txt");
    let staged = json!({"DiffGitChange":{"generation":generation,"index":notes,"kind":"staged"}});
    workspace.send(&format!("command {staged}"));
    let diff = workspace.diff();
    assert_eq!(diff["status"], "ready", "{diff}");
    assert_eq!(
        diff["labels"],
        json!(["HEAD: notes.txt", "Staged: notes.txt"])
    );
    assert_eq!(diff["hunk_count"], 1);
    let staged_rows = rows(&diff);
    assert!(staged_rows.contains(&(None, text("staged"))), "{diff}");
    assert!(!staged_rows.iter().any(|row| row.1 == text("unstaged")));
    let unstaged =
        json!({"DiffGitChange":{"generation":generation,"index":notes,"kind":"unstaged"}});
    workspace.send(&format!("command {unstaged}"));
    let diff = workspace.diff();
    assert_eq!(
        diff["labels"],
        json!(["Staged: notes.txt", "On disk: notes.txt"])
    );
    assert_eq!(diff["hunk_count"], 1);
    let unstaged_rows = rows(&diff);
    assert!(unstaged_rows.contains(&(None, text("unstaged"))), "{diff}");
    assert!(unstaged_rows.contains(&(text("staged"), text("staged"))));

    // An added file diffs against an empty, labelled HEAD side.
    let added =
        json!({"DiffGitChange":{"generation":generation,"index":row("added.txt"),"kind":"staged"}});
    workspace.send(&format!("command {added}"));
    let diff = workspace.diff();
    assert_eq!(
        diff["labels"],
        json!(["HEAD: not in HEAD (new file)", "Staged: added.txt"])
    );
    assert_eq!(rows(&diff), [(None, text("new"))]);

    // Quick View on the cursor file offers both diffs and shows the chosen one.
    let jump = json!({"JumpGitChange":{"generation":generation,"index":notes}});
    workspace.send(&format!("command {jump}"));
    workspace.send("exec view.quick_toggle null");
    workspace.send(r#"command {"SetQuickViewGitDiff":{"kind":"unstaged"}}"#);
    let quick = workspace.settle(
        json!({"QuickViewGitDiff":{"offset":0,"len":50}}),
        |answer| answer["QuickViewGitDiff"]["window"]["status"] == "ready",
    )["QuickViewGitDiff"]
        .clone();
    assert_eq!(quick["available"], json!(["staged", "unstaged"]));
    assert_eq!(quick["kind"], "unstaged");
    assert!(rows(&quick["window"]).contains(&(None, text("unstaged"))));

    // History follows the rename: both commits, each with its path.
    workspace.send(&format!("command {}", history_of("new name.txt")));
    let history = workspace.settle(
        json!({"GitFileHistory":{"offset":0,"limit":50}}),
        |answer| answer["GitFileHistory"]["Ready"]["loading"] == false,
    )["GitFileHistory"]["Ready"]
        .clone();
    assert_eq!(history["total"], 2, "{history}");
    assert_eq!(history["has_more"], false);
    let commits = history["commits"].as_array().unwrap();
    assert_eq!(commits[0]["oid"], second);
    assert_eq!(commits[0]["path"], "new name.txt");
    assert_eq!(commits[0]["parent_path"], "old name.txt");
    assert_eq!(commits[1]["oid"], first);
    assert_eq!(commits[1]["path"], "old name.txt");
    // Diffing the rename commit against its parent: same content, no hunks.
    let rename = json!({"DiffGitHistoryCommit":{"generation":history["generation"],"index":0}});
    workspace.send(&format!("command {rename}"));
    let diff = workspace.diff();
    assert_eq!(diff["hunk_count"], 0, "{diff}");
    // Both sides hold the file, not two empty blobs.
    assert_eq!(
        rows(&diff),
        ["alpha", "beta", "gamma"].map(|line| (text(line), text(line)))
    );
    assert_eq!(
        diff["labels"],
        json!([
            format!("{}: old name.txt", &first[..8]),
            format!("{}: new name.txt", &second[..8])
        ])
    );

    // Blame only for the asked lines, naming the commit of each line.
    workspace.send(&format!("command {}", blame_of("notes.txt")));
    let blame = workspace.settle(json!("GitBlame"), |answer| {
        answer["GitBlame"]["Ready"].is_object()
    })["GitBlame"]["Ready"]
        .clone();
    assert_eq!(
        (blame["start"].clone(), blame["end"].clone()),
        (json!(1), json!(3))
    );
    let lines = blame["lines"].as_array().unwrap();
    let blamed: Vec<_> = lines
        .iter()
        .map(|line| {
            (
                line["line"].as_u64().unwrap(),
                line["oid"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        blamed,
        [
            (1, first.as_str()),
            (2, second.as_str()),
            (3, first.as_str())
        ]
    );
    workspace.send(r#"command "CancelGitBlame""#);
    assert_eq!(workspace.query(json!("GitBlame"))["GitBlame"], "Idle");

    // Switching Git off refuses everything again without another Git run.
    workspace.send(r#"command {"SetGitEnabled":{"enabled":false}}"#);
    // A query answers only after the switch has been applied.
    assert_eq!(
        workspace.query(json!("GitSettings"))["GitSettings"]["enabled"],
        false
    );
    let trace = std::fs::read_to_string(stores.join("git-trace.log")).unwrap();
    for command in &refused {
        workspace.send(&format!("command-refused {command}"));
    }
    workspace.send(&format!("command-refused {staged}"));
    workspace.send(&format!("command-refused {rename}"));
    assert_eq!(
        workspace.query(json!({"GitFileHistory":{"offset":0,"limit":50}}))["GitFileHistory"],
        "Disabled"
    );
    assert_eq!(
        workspace.query(json!({"QuickViewGitDiff":{"offset":0,"len":50}}))["QuickViewGitDiff"]
            ["kind"],
        Value::Null
    );
    workspace.finish();
    assert_eq!(
        std::fs::read_to_string(stores.join("git-trace.log")).unwrap(),
        trace
    );
}
