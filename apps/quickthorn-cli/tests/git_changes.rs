#![allow(clippy::unwrap_used)]

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

fn git(root: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command.current_dir(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

struct Workspace {
    child: Child,
    input: ChildStdin,
    rows: Receiver<String>,
}

impl Workspace {
    fn start(root: &Path, stores: &Path, missing_git: bool) -> Self {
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
        command.env("GIT_TRACE", stores.join("git-trace.log"));
        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_PREFIX",
        ] {
            command.env(variable, stores.join("unrelated"));
        }
        if missing_git {
            command.env("PATH", "");
        }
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

    fn page(&mut self, offset: usize) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let page =
                self.query(json!({"GitChanges":{"offset":offset,"limit":2}}))["GitChanges"].clone();
            if page != "Pending" && page["Ready"]["refreshing"] != true {
                return page;
            }
            assert!(Instant::now() < deadline, "Git scan did not finish");
            std::thread::sleep(Duration::from_millis(20));
        }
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

#[test]
fn workspace_git_changes_page_jump_refresh_and_toggle() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let stores = fixture.path().join("stores");
    std::fs::create_dir_all(repo.join("nested")).unwrap();
    std::fs::create_dir_all(&stores).unwrap();
    git(&repo, &["init", "--template=", "-b", "main"]);
    git(&repo, &["config", "core.hooksPath", ".git/no-hooks"]);
    for (name, contents) in [
        ("mixed", "base"),
        ("deleted", "delete"),
        ("untouched", "untouched"),
        (".gitignore", "build/\n"),
        ("nested/anchor", "anchor"),
    ] {
        std::fs::write(repo.join(name), contents).unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Quickthorn",
            "-c",
            "user.email=quickthorn@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "fixture",
        ],
    );
    std::fs::write(repo.join("mixed"), "staged").unwrap();
    git(&repo, &["add", "mixed"]);
    std::fs::write(repo.join("mixed"), "unstaged").unwrap();
    std::fs::remove_file(repo.join("deleted")).unwrap();
    std::fs::write(repo.join("nested/untracked file"), "new").unwrap();
    std::fs::create_dir(repo.join("build")).unwrap();
    std::fs::write(repo.join("build/output"), "ignored").unwrap();

    #[cfg(unix)]
    let entry = {
        let alias = fixture.path().join("repo alias");
        std::os::unix::fs::symlink(&repo, &alias).unwrap();
        alias.join("nested")
    };
    #[cfg(not(unix))]
    let entry = repo.join("nested").join("..").join("nested");
    let mut workspace = Workspace::start(&entry, &stores, false);
    let open = r#"{"OpenGitChanges":{"pane":"left"}}"#;
    workspace.send(&format!("command-refused {open}"));
    workspace.send(r#"command-refused "RefreshGitChanges""#);
    workspace.send(r#"command-refused {"JumpGitChange":{"generation":1,"index":0}}"#);
    assert_eq!(workspace.page(0), "Disabled");
    assert!(!stores.join("git-trace.log").exists());

    workspace.send(r#"command {"SetGitEnabled":{"enabled":true}}"#);
    workspace.send(&format!("command {open}"));
    let first = workspace.page(0)["Ready"].clone();
    assert_eq!(first["total"], 3);
    assert_eq!(first["branch"], "main");
    let rows = first["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["path"], "deleted");
    assert_eq!(rows[0]["unstaged"], "D");
    assert_eq!(rows[1]["path"], "mixed");
    assert_eq!(rows[1]["staged"], "M");
    assert_eq!(rows[1]["unstaged"], "M");
    let second = workspace.page(2)["Ready"].clone();
    assert_eq!(second["rows"].as_array().unwrap().len(), 1);
    assert_eq!(second["rows"][0]["path"], "nested/untracked file");

    assert_eq!(second["rows"][0]["staged"], "?");
    assert_eq!(second["rows"][0]["unstaged"], "?");
    let trace = std::fs::read_to_string(stores.join("git-trace.log")).unwrap();
    assert!(trace.contains("rev-parse"), "{trace}");
    assert_eq!(trace.matches("status --porcelain=v2").count(), 1, "{trace}");

    let before = workspace.query(json!("Workspace"));
    let jump = json!({"JumpGitChange":{"generation":first["generation"],"index":1}});
    workspace.send(&format!("command {jump}"));
    let after = workspace.query(json!("Workspace"));
    assert_eq!(before["Workspace"]["right"], after["Workspace"]["right"]);
    assert_ne!(
        before["Workspace"]["left"]["tabs"][0]["path"],
        after["Workspace"]["left"]["tabs"][0]["path"]
    );

    let tab = after["Workspace"]["left"]["active_tab"].clone();
    let listing = workspace.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":50}}));
    let cursor = listing["Window"]["cursor_index"].as_u64().unwrap() as usize;
    assert_eq!(listing["Window"]["rows"][cursor]["name"], "mixed");

    git(&repo, &["add", "mixed"]);
    workspace.send(r#"command "RefreshGitChanges""#);
    let refreshed = workspace.page(0)["Ready"].clone();
    assert_eq!(refreshed["rows"][1]["staged"], "M");
    assert_eq!(refreshed["rows"][1]["unstaged"], ".");
    assert_ne!(refreshed["generation"], first["generation"]);
    workspace.send(&format!("command-refused {jump}"));

    workspace.send(r#"command "RefreshGitChanges""#);
    workspace.send(r#"command {"SetGitEnabled":{"enabled":false}}"#);
    assert_eq!(workspace.page(0), "Disabled");
    workspace.send(r#"command {"SetGitEnabled":{"enabled":true}}"#);
    assert_eq!(workspace.page(0), "Closed");
    workspace.send(&format!("command {open}"));
    assert_eq!(workspace.page(0)["Ready"]["total"], 3);
    git(&repo, &["config", "status.renames", "false"]);
    git(&repo, &["mv", "untouched", "renamed file"]);
    workspace.send(r#"command "RefreshGitChanges""#);
    let renamed = workspace.page(2)["Ready"]["rows"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(renamed[0]["path"], "renamed file");
    assert_eq!(renamed[0]["original"], "untouched");
    assert_eq!(renamed[0]["staged"], "R");
    // Reopening asks git nothing. A late report of the rename above can still
    // cause a check of its own, so one quiet reopen is enough.
    let status_checks = || {
        std::fs::read_to_string(stores.join("git-trace.log"))
            .unwrap()
            .matches("status --porcelain=v2")
            .count()
    };
    let quiet_reopen = (0..5).any(|_| {
        let before = status_checks();
        workspace.send(r#"command {"OpenGitChanges":{"pane":"right"}}"#);
        assert_eq!(workspace.page(2)["Ready"]["rows"][0], renamed[0]);
        status_checks() == before
    });
    assert!(quiet_reopen, "reopening must not ask git for the status");

    workspace.finish();

    let mut unavailable = Workspace::start(&repo.join("nested"), &stores, true);
    assert_eq!(
        unavailable.query(json!("GitSettings"))["GitSettings"],
        json!({"installed":false,"enabled":true,"dim_ignored":false,"badge_position":"right"})
    );
    unavailable.send(&format!("command {open}"));
    assert!(unavailable.page(0)["Unavailable"]
        .as_str()
        .unwrap()
        .contains("Git is unavailable"));
    assert!(
        unavailable.query(json!({"FolderContext":{"pane":"left"}}))["FolderContext"].is_object()
    );
    unavailable.finish();

    let listing = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .env("PATH", "")
        .arg("ls")
        .arg(&repo)
        .output()
        .unwrap();
    assert!(
        listing.status.success(),
        "{}",
        String::from_utf8_lossy(&listing.stderr)
    );
    assert!(String::from_utf8_lossy(&listing.stdout).contains("renamed file"));
}
#[cfg(windows)]
#[test]
fn workspace_git_jump_preserves_the_junction_route() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("physical");
    let alias = fixture.path().join("visible");
    let stores = fixture.path().join("stores");
    std::fs::create_dir_all(repo.join("nested")).unwrap();
    std::fs::create_dir(&stores).unwrap();
    git(&repo, &["init", "--template=", "-b", "main"]);
    std::fs::write(repo.join("changed file"), "change").unwrap();

    let link_directory = |link: &Path, target: &Path| {
        let junction = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            junction.status.success(),
            "{}",
            String::from_utf8_lossy(&junction.stderr)
        );
    };
    link_directory(&alias, &repo);
    let data = fixture.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("item.txt"), "change").unwrap();
    link_directory(&repo.join("vendor"), &data);

    let mut workspace = Workspace::start(&repo.join("nested"), &stores, false);
    let native_path = |path: &Path| quickthorn_vfs::VPath::from_os_path(path).unwrap().display();
    let navigate = json!({"Navigate":{"path":native_path(&alias.join("nested"))}});
    workspace.send(&format!("command {navigate}"));
    workspace.send(r#"command {"SetGitEnabled":{"enabled":true}}"#);
    workspace.send(r#"command {"OpenGitChanges":{"pane":"right"}}"#);
    assert_eq!(workspace.page(0)["Ready"]["total"], 2);
    workspace.send(r#"command {"OpenGitChanges":{"pane":"left"}}"#);
    let page = workspace.page(0)["Ready"].clone();
    assert_eq!(page["rows"][0]["path"], "changed file");
    let before = workspace.query(json!("Workspace"));
    assert_eq!(
        before["Workspace"]["left"]["tabs"][0]["path"],
        native_path(&alias.join("nested"))
    );
    let jump = json!({"JumpGitChange":{"generation":page["generation"],"index":0}});
    workspace.send(&format!("command {jump}"));
    let after = workspace.query(json!("Workspace"));
    assert_eq!(
        after["Workspace"]["left"]["tabs"][0]["path"],
        native_path(&alias)
    );
    assert_eq!(after["Workspace"]["right"], before["Workspace"]["right"]);
    let tab = after["Workspace"]["left"]["active_tab"].clone();
    let window = workspace.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":20}}));
    let cursor = window["Window"]["cursor_index"].as_u64().unwrap() as usize;
    assert_eq!(window["Window"]["rows"][cursor]["name"], "changed file");
    workspace.send("exec nav.refresh null");
    let refreshed = workspace.query(json!("Workspace"));
    assert_eq!(
        refreshed["Workspace"]["left"]["tabs"][0]["path"],
        native_path(&alias)
    );
    assert_eq!(
        refreshed["Workspace"]["right"],
        before["Workspace"]["right"]
    );
    let index = page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .position(|row| Path::new(row["path"].as_str().unwrap()) == Path::new("vendor/item.txt"))
        .unwrap();
    let jump = json!({"JumpGitChange":{"generation":page["generation"],"index":index}});
    workspace.send(&format!("command {jump}"));
    let inside = workspace.query(json!("Workspace"));
    assert_eq!(
        inside["Workspace"]["left"]["tabs"][0]["path"],
        native_path(&alias.join("vendor"))
    );
    assert_eq!(inside["Workspace"]["right"], before["Workspace"]["right"]);
    let window = workspace.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":20}}));
    let cursor = window["Window"]["cursor_index"].as_u64().unwrap() as usize;
    assert_eq!(window["Window"]["rows"][cursor]["name"], "item.txt");
    workspace.finish();
    let trace = std::fs::read_to_string(stores.join("git-trace.log")).unwrap();
    assert_eq!(trace.matches("status --porcelain=v2").count(), 1);
    std::fs::remove_dir(repo.join("vendor")).unwrap();
    std::fs::remove_dir(&alias).unwrap();
}
