#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use quickthorn_api::{Command, Event, Query, QueryResult, TabId};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, to_api_event, EventSubscription,
    PaneSide, SettingsStore, Workspace,
};
use quickthorn_vfs::{LocalProvider, MountTable, VPath};
use serde_json::{json, Value};

fn git(path: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(path)
        .args(args)
        .output()
        .expect("run Git");
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).expect("Git text")
}

struct Fixture {
    workspace: Workspace,
    tab: TabId,
    events: mpsc::Receiver<Event>,
    linked: std::path::PathBuf,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let source = temp.path().join("source");
        std::fs::create_dir_all(source.join("visible/nested")).expect("visible folder");
        git(&source, &["init", "-b", "base"]);
        std::fs::write(source.join("visible/tracked"), "original\n").expect("tracked file");
        std::fs::write(source.join("visible/nested/child"), "original\n").expect("outside file");
        git(&source, &["add", "."]);
        git(
            &source,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "fixture",
            ],
        );
        let linked = temp.path().join("linked");
        git(
            &source,
            &[
                "worktree",
                "add",
                "-b",
                "linked",
                linked.to_str().expect("fixture path"),
            ],
        );

        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(LocalProvider::new(linked.join("visible"))),
        );
        let store = SettingsStore::at(temp.path().join("settings.toml"));
        let mut settings = store.load().expect("settings");
        settings.vcs.git = true;
        store.save(&settings).expect("save settings");
        let mut workspace =
            Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
        workspace.set_settings_store(store);
        let tab = workspace.column(PaneSide::Left).active().id();
        let events: EventSubscription = workspace.subscribe();
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(tagged) = events.recv() {
                let Some(event) = to_api_event(tagged) else {
                    continue;
                };
                if send.send(event).is_err() {
                    break;
                }
            }
        });
        let mut fixture = Self {
            workspace,
            tab,
            events: receive,
            linked,
            _temp: temp,
        };
        while !fixture
            .workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .session()
            .is_complete()
        {
            fixture
                .events
                .recv_timeout(Duration::from_secs(8))
                .expect("listing event");
        }
        fixture.window();
        fixture.wait_for(|window| {
            window["git"]["state"] == "current"
                && window["rows"]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty())
        });
        fixture
    }

    fn window(&mut self) -> Value {
        let result = handle_query(
            Some(&mut self.workspace),
            &build_registry().expect("registry"),
            &default_keymap().expect("keymap"),
            Query::ListWindow {
                tab: self.tab,
                offset: 0,
                len: 20,
            },
        )
        .expect("list window");
        let QueryResult::Window(window) = result else {
            panic!("expected window");
        };
        serde_json::to_value(window).expect("window JSON")
    }

    fn wait_for(&mut self, matches: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut invalidated = false;
        loop {
            let event = self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("expected event for the updated window");
            invalidated |= matches!(event, Event::GitMarkersChanged { tab, .. } if tab == self.tab);
            let window = self.window();
            if invalidated && matches(&window) {
                return window;
            }
        }
    }

    fn command(&mut self, command: Command) {
        handle_command(
            &mut self.workspace,
            &build_registry().expect("registry"),
            command,
        )
        .expect("command");
    }
}

fn marker(window: &Value, name: &str) -> Option<Value> {
    let index = window["rows"]
        .as_array()?
        .iter()
        .position(|row| row["name"] == name)?;
    Some(window["git"]["markers"][index].clone())
}

#[test]
fn visible_folder_watch_lands_a_new_marker() {
    let mut f = Fixture::new();
    let name = "new-in-visible-folder";
    std::fs::write(f.linked.join("visible").join(name), "new").expect("new file");
    f.wait_for(|window| {
        marker(window, name)
            == Some(json!({
                "change": {"index": "?", "worktree": "?", "conflicted": false}
            }))
    });
}

#[test]
fn linked_worktree_index_and_head_invalidate_without_visible_folder_changes() {
    let mut f = Fixture::new();
    std::fs::write(f.linked.join("visible/tracked"), "modified\n").expect("modify file");
    f.wait_for(|window| marker(window, "tracked").is_some_and(|m| m["change"]["worktree"] == "M"));
    git(&f.linked, &["add", "visible/tracked"]);
    f.wait_for(|window| marker(window, "tracked").is_some_and(|m| m["change"]["index"] == "M"));
    let branch = "external-branch";
    git(&f.linked, &["checkout", "-b", branch]);
    f.wait_for(|window| window["git"]["branch"] == branch);
}

#[test]
fn focus_command_rescans_the_visible_worktree() {
    let mut f = Fixture::new();
    std::fs::write(f.linked.join("visible/nested/child"), "changed").expect("deep edit");
    let command = serde_json::from_value(json!("AppFocused")).expect("AppFocused wire command");
    f.command(command);
    f.wait_for(|window| marker(window, "nested").is_some_and(|m| m.get("folder").is_some()));
}

#[test]
fn manual_pane_refresh_rescans_git() {
    let mut f = Fixture::new();
    std::fs::write(f.linked.join("visible/nested/child"), "changed").expect("deep edit");
    f.command(Command::Execute {
        id: "nav.refresh".into(),
        args: Value::Null,
        binding_chord: None,
    });
    f.wait_for(|window| marker(window, "nested").is_some_and(|m| m.get("folder").is_some()));
}

#[test]
fn quickthorn_status_does_not_write_the_index_or_trigger_itself() {
    let mut f = Fixture::new();
    // An event left from the first scan would pass for the focus scan below.
    while f.events.recv_timeout(Duration::from_millis(500)).is_ok() {}
    let git_dir = git(&f.linked, &["rev-parse", "--absolute-git-dir"]);
    let index = Path::new(git_dir.trim()).join("index");
    let before = std::fs::read(&index).expect("index");
    let modified = index
        .metadata()
        .expect("index metadata")
        .modified()
        .expect("index mtime");

    // A changed stat entry gives an ordinary git status a reason to rewrite
    // the index even though the file contents have stayed clean. Adding an
    // untracked nested file ensures the focus scan changes visible state so
    // we can observe its completion deterministically.
    let child = std::fs::File::options()
        .write(true)
        .open(f.linked.join("visible/nested/child"))
        .expect("tracked file");
    child
        .set_times(std::fs::FileTimes::new().set_modified(modified - Duration::from_secs(60)))
        .expect("change nested file mtime");
    std::fs::write(f.linked.join("visible/nested/probe"), "probe").expect("probe file");
    f.command(serde_json::from_value(json!("AppFocused")).expect("focus command"));

    // No window query here, so the sole allowed event is the completed scan.
    // Starting Git can take long on a busy computer.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let event = f
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("focus scan");
        if matches!(event, Event::GitMarkersChanged { tab, .. } if tab == f.tab) {
            break;
        }
    }
    assert_eq!(std::fs::read(&index).expect("unchanged index"), before);
    assert_eq!(
        index
            .metadata()
            .expect("index metadata")
            .modified()
            .expect("index mtime"),
        modified
    );
    let deadline = Instant::now() + Duration::from_millis(750);
    while let Ok(event) = f
        .events
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        assert!(
            !matches!(event, Event::GitMarkersChanged { tab, .. } if tab == f.tab),
            "Quickthorn's status triggered another scan"
        );
    }
}

#[test]
fn unchanged_focus_scan_emits_no_git_invalidation() {
    let mut f = Fixture::new();
    while f.events.try_recv().is_ok() {}
    f.command(serde_json::from_value(json!("AppFocused")).expect("focus command"));
    let deadline = Instant::now() + Duration::from_millis(750);
    while let Ok(event) = f
        .events
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        assert!(
            !matches!(event, Event::GitMarkersChanged { tab, .. } if tab == f.tab),
            "unchanged focus scan must not emit a redundant GitMarkersChanged"
        );
    }
}
