#![allow(clippy::panic, clippy::unwrap_used)]

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(30);

fn checked(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn git_command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command.env("GIT_CONFIG_NOSYSTEM", "1").env(
        "GIT_CONFIG_GLOBAL",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
    );
    command
}

struct Fixture {
    repo: PathBuf,
    control: PathBuf,
    real_git: PathBuf,
}

impl Fixture {
    fn new(root: &Path) -> Self {
        let exe = format!("git{}", std::env::consts::EXE_SUFFIX);
        let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(&exe))
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("{exe} is required"));
        let repo = root.join("repo");
        let control = root.join("wrapper");
        fs::create_dir_all(repo.join("a/b")).unwrap();
        fs::create_dir(&control).unwrap();
        File::create(control.join("launches")).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        checked(
            Command::new(rustc)
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tests/fixtures/git_marker_wrapper.rs"),
                )
                .arg("-o")
                .arg(control.join(exe))
                .output()
                .unwrap(),
        );
        let fixture = Self {
            repo,
            control,
            real_git,
        };
        fixture.git(&["init", "--template=", "-b", "main"]);
        fixture.git(&["config", "user.email", "quickthorn-fixture@example.invalid"]);
        fixture.git(&["config", "user.name", "Quickthorn fixture"]);
        for path in [
            "clean.txt",
            "modified.txt",
            "mixed.txt",
            "conflict.txt",
            "a/b/deep.txt",
        ] {
            fixture.write(path, "initial\n");
        }
        fixture.write(".gitignore", "/build/\n");
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-m", "initial"]);
        fixture.git(&["switch", "-c", "side"]);
        fixture.write("conflict.txt", "side\n");
        fixture.git(&["commit", "-am", "side"]);
        fixture.git(&["switch", "main"]);
        fixture.write("conflict.txt", "main\n");
        fixture.git(&["commit", "-am", "main"]);
        let merge = git_command(&fixture.real_git)
            .current_dir(&fixture.repo)
            .args(["merge", "--no-edit", "side"])
            .output()
            .unwrap();
        assert_eq!(merge.status.code(), Some(1));

        fixture.write("modified.txt", "modified\n");
        fixture.write("mixed.txt", "staged\n");
        fixture.git(&["add", "mixed.txt"]);
        fixture.write("mixed.txt", "unstaged\n");
        fixture.write("untracked.txt", "new\n");
        fixture.write("a/b/deep.txt", "deep change\n");
        fs::create_dir(fixture.repo.join("build")).unwrap();
        for name in ["one", "two"] {
            fixture.write(&format!("build/{name}"), "ignored");
        }
        fs::create_dir(fixture.repo.join("archives")).unwrap();
        let mut zip =
            zip::ZipWriter::new(File::create(fixture.repo.join("archives/bundle.zip")).unwrap());
        zip.start_file("inside.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"archive payload").unwrap();
        zip.finish().unwrap();
        fixture
    }

    fn write(&self, path: &str, content: &str) {
        fs::write(self.repo.join(path), content).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        String::from_utf8(
            checked(
                git_command(&self.real_git)
                    .current_dir(&self.repo)
                    .args(args)
                    .output()
                    .unwrap(),
            )
            .stdout,
        )
        .unwrap()
    }

    fn launches(&self) -> Vec<String> {
        fs::read_to_string(self.control.join("launches"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn porcelain(&self) -> (String, BTreeMap<String, Value>) {
        let status = self.git(&[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "--ignored=matching",
        ]);
        let mut branch = None;
        let mut markers = BTreeMap::new();
        let mut folders = BTreeMap::<_, usize>::new();
        for line in status.lines() {
            if let Some(head) = line.strip_prefix("# branch.head ") {
                branch = Some(head.to_owned());
            }
            let (path, xy, conflicted) = match line.as_bytes()[0] {
                b'1' | b'u' => {
                    let conflicted = line.starts_with("u ");
                    let fields: Vec<_> = line.split(' ').collect();
                    (fields.last().copied().unwrap(), fields[1], conflicted)
                }
                b'?' => (&line[2..], "??", false),
                b'!' => {
                    markers.insert(line[2..].trim_end_matches('/').to_owned(), json!("ignored"));
                    continue;
                }
                _ => continue,
            };
            if let Some((folder, _)) = path.split_once('/') {
                *folders.entry(folder.to_owned()).or_default() += 1;
            } else {
                let mut xy = xy.chars();
                markers.insert(path.to_owned(), json!({"change":{
                    "index":xy.next().unwrap(), "worktree":xy.next().unwrap(), "conflicted":conflicted
                }}));
            }
        }
        for (folder, count) in folders {
            markers.insert(folder, json!({"folder":{"changed_descendants":count}}));
        }
        let collapsed = self.git(&["status", "--porcelain", "--untracked-files=normal"]);
        for name in collapsed
            .lines()
            .filter_map(|line| line.strip_prefix("?? ")?.strip_suffix('/'))
        {
            markers.insert(
                name.to_owned(),
                json!({"change":{"index":"?","worktree":"?","conflicted":false}}),
            );
        }
        (branch.unwrap(), markers)
    }
}

struct Workspace {
    child: Child,
    input: ChildStdin,
    rows: Receiver<String>,
}

impl Workspace {
    fn start(fixture: &Fixture, stores: &Path) -> Self {
        fs::create_dir(stores).unwrap();
        let mut command = git_command(Path::new(env!("CARGO_BIN_EXE_quickthorn-cli")));
        command.args(["workspace", "--root"]).arg(&fixture.repo);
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
        let mut child = command
            .env("PATH", &fixture.control)
            .env("QUICKTHORN_TEST_GIT_CONTROL", &fixture.control)
            .env("QUICKTHORN_TEST_REAL_GIT", &fixture.real_git)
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

    fn record(&self, prefix: &str) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let line = self
                .rows
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("waiting for {prefix}: {error}"));
            if let Some(payload) = line.strip_prefix(prefix) {
                return serde_json::from_str(payload).unwrap();
            }
        }
    }

    fn query(&mut self, query: Value) -> Value {
        self.send(&format!("query-api {query}"));
        self.record("result: ")
    }

    fn window(&mut self, tab: &Value) -> Value {
        self.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":50}}))["Window"].clone()
    }

    fn marker_event(&mut self, tab: &Value, after: &mut u64) {
        self.send(&format!("wait-git-markers {tab} {after}"));
        let record = self.record("event: ");
        let event = &record["GitMarkersChanged"];
        assert_eq!(&event["tab"], tab);
        let generation = event["generation"].as_u64().unwrap();
        assert!(generation > *after);
        *after = generation;
    }

    fn finish(mut self) {
        self.send("quit");
        eventually(|| {
            self.child
                .try_wait()
                .unwrap()
                .map(|status| assert!(status.success()))
        });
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

fn eventually<T>(mut next: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = next() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "Git fixture did not reach the expected state"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn names(window: &Value) -> impl Iterator<Item = &str> {
    window["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
}

fn markers(window: &Value) -> BTreeMap<String, Value> {
    let markers = window["git"]["markers"].as_array().unwrap();
    assert_eq!(names(window).count(), markers.len());
    names(window)
        .zip(markers)
        .filter(|(_, marker)| !marker.is_null())
        .map(|(name, marker)| (name.to_owned(), marker.clone()))
        .collect()
}

#[test]
fn workspace_git_badges_arrive_after_listing_and_follow_git_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(temp.path());
    let (branch, expected) = fixture.porcelain();
    for name in [
        "modified.txt",
        "mixed.txt",
        "conflict.txt",
        "untracked.txt",
        "a",
        "build",
    ] {
        assert!(
            expected.contains_key(name),
            "fixture lacks expected status for {name}"
        );
    }
    assert_eq!(expected["conflict.txt"]["change"]["conflicted"], true);
    assert!(!expected.contains_key("clean.txt"));
    let hold = fixture.control.join("hold-status");
    File::create(&hold).unwrap();
    let mut ws = Workspace::start(&fixture, &temp.path().join("stores"));
    let tab = ws.query(json!("Workspace"))["Workspace"]["left"]["active_tab"].clone();
    ws.send(r#"command-nowait {"SetGitEnabled":{"enabled":true}}"#);
    let first = ws.window(&tab);
    assert!(names(&first).any(|name| name == "clean.txt"));
    assert_eq!(first["git"]["state"], "pending");
    assert!(markers(&first).is_empty());

    let launches = eventually(|| {
        let launches = fixture.launches();
        launches
            .iter()
            .any(|args| args.contains("status --porcelain=v2"))
            .then_some(launches)
    });
    let commands = [
        "rev-parse --show-toplevel --absolute-git-dir",
        "status --porcelain=v2",
    ];
    assert_eq!(launches.len(), commands.len(), "{launches:?}");
    for (launch, expected_command) in launches.iter().zip(commands) {
        assert!(launch.contains(expected_command), "{launch:?}");
    }
    for _ in 0..3 {
        let pending = ws.window(&tab);
        assert_eq!(pending["git"]["state"], "pending");
        assert!(markers(&pending).is_empty());
    }
    assert_eq!(fixture.launches(), launches);
    fs::remove_file(hold).unwrap();

    let mut generation = 0;
    ws.marker_event(&tab, &mut generation);
    let window = ws.window(&tab);
    assert_eq!(window["git"]["state"], "current");
    assert_eq!(window["git"]["branch"], branch);
    let mut changed = expected.clone();
    changed.remove("build");
    assert_eq!(markers(&window), changed);
    ws.marker_event(&tab, &mut generation);
    let window = ws.window(&tab);
    assert_eq!(markers(&window), expected);
    let after_ignore = fixture.launches();
    let Some([directories, ignore]) = after_ignore.strip_prefix(launches.as_slice()) else {
        panic!("expected one visible-window ignore batch: {after_ignore:?}");
    };
    assert!(
        directories
            .contains("ls-files -z --others --exclude-standard --directory --no-empty-directory"),
        "{directories}"
    );
    assert!(ignore.contains("check-ignore --stdin -z"), "{ignore}");
    let input = fs::read_to_string(fixture.control.join("ignore-input")).unwrap();
    let visible_unmarked: BTreeSet<_> = names(&window)
        .filter(|name| *name != ".." && !changed.contains_key(*name))
        .collect();
    let checked_names = input
        .split_terminator('\0')
        .map(|path| path.strip_prefix("./").unwrap_or(path))
        .collect::<BTreeSet<_>>();
    assert_eq!(checked_names, visible_unmarked);

    fixture.git(&["add", "modified.txt"]);
    let (_, staged) = fixture.porcelain();
    assert_ne!(expected["modified.txt"], staged["modified.txt"]);
    ws.send("exec nav.refresh");
    eventually(|| {
        ws.marker_event(&tab, &mut generation);
        let window = ws.window(&tab);
        (window["git"]["state"] == "current" && markers(&window) == staged).then_some(())
    });

    File::create(fixture.control.join("fail-status")).unwrap();
    ws.send("exec nav.refresh");
    let stale = eventually(|| {
        ws.marker_event(&tab, &mut generation);
        let window = ws.window(&tab);
        (window["git"]["state"] == "stale").then_some(window)
    });
    assert_eq!(markers(&stale), staged);

    ws.send(r#"command-nowait {"SetGitEnabled":{"enabled":false}}"#);
    assert!(ws.window(&tab).get("git").is_none());
    let stopped = fixture.launches();
    let archives = quickthorn_vfs::VPath::from_os_path(&fixture.repo.join("archives"))
        .unwrap()
        .display();
    ws.send(&format!(
        "command {}",
        json!({"Navigate":{"path":archives}})
    ));
    ws.send("exec nav.refresh");
    ws.send(r#"command "AppFocused""#);
    let window = ws.window(&tab);
    assert!(window.get("git").is_none());
    assert!(names(&window).any(|name| name == "bundle.zip"));
    assert_eq!(fixture.launches(), stopped);

    // Position on the ZIP while disabled. Enable before entering and avoid
    // settling both panes, which would legitimately query the right local tab.
    ws.send("exec cursor.first");
    ws.send("exec cursor.down");
    ws.send(r#"command-nowait {"SetGitEnabled":{"enabled":true}}"#);
    ws.send("exec-nowait nav.enter");
    let inside = eventually(|| {
        let window = ws.window(&tab);
        window["complete"]
            .as_bool()
            .filter(|complete| *complete)
            .map(|_| window)
    });
    assert!(names(&inside).any(|name| name == "inside.txt"), "{inside}");
    assert!(inside.get("git").is_none());
    ws.send(r#"command-nowait "AppFocused""#);
    ws.finish();
    assert_eq!(fixture.launches(), stopped);
}

#[cfg(feature = "dev-fixtures")]
#[test]
fn bench_checks_git_listing_with_the_existing_enumeration_budget() {
    let temp = tempfile::tempdir().unwrap();
    let trace = temp.path().join("git-trace.log");
    let output = checked(
        git_command(Path::new(env!("CARGO_BIN_EXE_quickthorn-cli")))
            .env("GIT_TRACE", &trace)
            .env("QUICKTHORN_BENCH_MULTIPLIER", "1000")
            .args(["bench", "--check", "--entries", "12"])
            .output()
            .unwrap(),
    );
    let report = String::from_utf8(output.stdout).unwrap();
    let budget = |metric: &str| {
        let line = report
            .lines()
            .find(|line| line.starts_with(&format!("{metric}: ")))
            .unwrap_or_else(|| panic!("missing {metric} in {report}"));
        line.split_once(" (budget ")
            .unwrap()
            .1
            .split_once(')')
            .unwrap()
            .0
    };
    for metric in ["git-first-window", "git-enumerate"] {
        assert_eq!(budget(metric), budget("enumerate"));
    }

    let trace = fs::read_to_string(trace).unwrap();
    let discovers = trace.matches("rev-parse --show-toplevel").count();
    assert!(discovers > 0, "{trace}");
    assert_eq!(
        trace.matches("status --porcelain=v2").count(),
        discovers,
        "{trace}"
    );
}
