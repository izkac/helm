#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, Event, GitChangesPage, Query, QueryResult, TabId, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, to_api_event, EventSubscription,
    PaneSide, SettingsStore, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{LocalProvider, MountTable, VPath, VfsProvider};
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

fn workspace(
    provider: Arc<dyn VfsProvider + Send + Sync>,
    settings_path: &Path,
    enabled: bool,
) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let settings = SettingsStore::at(settings_path);
    let mut values = settings.load().expect("settings");
    values.vcs.git = enabled;
    settings.save(&values).expect("save settings");
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    workspace.set_settings_store(settings);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !workspace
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
    workspace
}

fn window(workspace: &mut Workspace, tab: TabId) -> Value {
    let result = handle_query(
        Some(workspace),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::ListWindow {
            tab,
            offset: 0,
            len: 100,
        },
    )
    .expect("list window");
    let QueryResult::Window(window) = result else {
        panic!("expected listing window");
    };
    let wire = serde_json::to_value(&window).expect("window JSON");
    assert_eq!(
        serde_json::from_value::<WindowResult>(wire.clone()).expect("window round trip"),
        window
    );
    wire
}

fn marker<'a>(window: &'a Value, name: &str) -> &'a Value {
    let rows = window["rows"].as_array().expect("rows");
    let index = rows
        .iter()
        .position(|row| row["name"] == name)
        .expect("fixture row");
    &window["git"]["markers"][index]
}

fn next_invalidation(events: &EventSubscription, tab: TabId) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(event) = events.try_recv().and_then(to_api_event) {
            let wire = serde_json::to_value(&event).expect("event JSON");
            assert_eq!(
                serde_json::from_value::<Event>(wire.clone()).expect("event round trip"),
                event
            );
            if wire["GitMarkersChanged"]["tab"] == json!(tab) {
                let payload = wire["GitMarkersChanged"].as_object().expect("invalidation");
                assert_eq!(payload.keys().collect::<Vec<_>>(), ["generation", "tab"]);
                return payload["generation"].as_u64().expect("generation");
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            Instant::now() < deadline,
            "no Git invalidation without a listing query"
        );
    }
}

fn wait_for_window(
    events: &EventSubscription,
    workspace: &mut Workspace,
    tab: TabId,
    ready: impl Fn(&Value) -> bool,
) -> (u64, Value) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let generation = next_invalidation(events, tab);
        let result = window(workspace, tab);
        if ready(&result) {
            return (generation, result);
        }
        assert!(
            Instant::now() < deadline,
            "Git window did not settle: {result}"
        );
    }
}

#[test]
fn local_window_starts_pending_and_invalidation_reveals_marks() {
    let temp = tempfile::tempdir().expect("temp dir");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("nested")).expect("nested folder");
    git(&repo, &["init", "-b", "fixture"]);
    std::fs::write(repo.join("nested/tracked"), "clean").expect("tracked folder");
    for name in ["modified", "both", "conflict", "clean"] {
        std::fs::write(repo.join(name), "original\n").expect("tracked file");
    }
    std::fs::write(repo.join(".gitignore"), "ignored\n").expect("ignore file");
    git(&repo, &["add", "."]);
    git(
        &repo,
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
    std::fs::write(repo.join("both"), "staged\n").expect("staged content");
    git(&repo, &["add", "both"]);
    std::fs::create_dir(repo.join("new-folder")).expect("untracked folder");
    std::fs::write(repo.join("new-folder/new"), "new").expect("untracked child");
    let changed_children = ["nested/change"];
    for name in ["both", "modified", "untracked", "ignored"]
        .into_iter()
        .chain(changed_children)
    {
        std::fs::write(repo.join(name), "new content\n").expect("changed file");
    }
    let oid = git(&repo, &["rev-parse", "HEAD"]);
    let base = git(&repo, &["rev-parse", "HEAD:conflict"]);
    let ours = git(&repo, &["rev-parse", ":both"]);
    let mut index_info = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("update fixture index");
    use std::io::Write;
    write!(
        index_info.stdin.take().expect("index input"),
        "0 {}\tconflict\n100644 {} 1\tconflict\n100644 {} 2\tconflict\n100644 {} 3\tconflict\n",
        "0".repeat(base.trim().len()),
        base.trim(),
        ours.trim(),
        base.trim()
    )
    .expect("write fixture conflict stages");
    assert!(index_info.wait().expect("fixture index").success());
    git(&repo, &["update-ref", "--no-deref", "HEAD", oid.trim()]);
    let mut workspace = workspace(
        Arc::new(LocalProvider::new(
            std::fs::canonicalize(&repo).expect("canonical repo"),
        )),
        &temp.path().join("settings.toml"),
        true,
    );
    let tab = workspace.column(PaneSide::Left).active().id();
    let events = workspace.subscribe();
    let first = window(&mut workspace, tab);
    assert_eq!(first["git"]["state"], "pending");
    let initial = first["git"]["markers"].as_array().expect("pending markers");
    assert_eq!(initial.len(), first["rows"].as_array().expect("rows").len());
    assert!(initial.iter().all(Value::is_null));

    // A folder watch can already have requested another scan when the first
    // invalidation arrives. Wait for the state this phase needs to assert.
    let (scan_generation, current) = wait_for_window(&events, &mut workspace, tab, |result| {
        result["git"]["state"] == "current"
    });
    assert_eq!(current["git"]["detached_commit"], &oid[..7]);
    assert_eq!(
        marker(&current, "new-folder"),
        marker(&current, "untracked")
    );
    assert_eq!(
        marker(&current, "modified"),
        &json!({"change":{"index":".","worktree":"M","conflicted":false}})
    );
    assert_eq!(
        marker(&current, "both"),
        &json!({"change":{"index":"M","worktree":"M","conflicted":false}})
    );
    assert_eq!(
        marker(&current, "untracked"),
        &json!({"change":{"index":"?","worktree":"?","conflicted":false}})
    );
    assert_eq!(
        marker(&current, "conflict"),
        &json!({"change":{"index":"U","worktree":"U","conflicted":true}})
    );
    assert_eq!(
        marker(&current, "nested"),
        &json!({"folder":{"changed_descendants":changed_children.len()}})
    );

    let (ignore_generation, ignored) = wait_for_window(&events, &mut workspace, tab, |result| {
        result["git"]["state"] == "current" && marker(result, "ignored") == "ignored"
    });
    assert!(ignore_generation > scan_generation);
    assert!(marker(&ignored, "clean").is_null());

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    handle_command(
        &mut workspace,
        &registry,
        Command::OpenGitChanges {
            pane: PaneSide::Left,
        },
    )
    .expect("open Git Changes");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let changes = handle_query(
            Some(&mut workspace),
            &registry,
            &keymap,
            Query::GitChanges {
                offset: 0,
                limit: 20,
            },
        )
        .expect("query Git Changes");
        if matches!(
            changes,
            QueryResult::GitChanges(GitChangesPage::Ready { .. })
        ) {
            break;
        }
        assert!(Instant::now() < deadline, "Git Changes did not open");
        std::thread::sleep(Duration::from_millis(5));
    }
    let tree = git(&repo, &["rev-parse", "HEAD^{tree}"]);
    let child = git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit-tree",
            tree.trim(),
            "-p",
            oid.trim(),
            "-m",
            "ahead of upstream",
        ],
    );
    git(&repo, &["update-ref", "refs/heads/upstream", oid.trim()]);
    git(&repo, &["update-ref", "refs/heads/fixture", child.trim()]);
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/fixture"]);
    git(&repo, &["branch", "--set-upstream-to=upstream", "fixture"]);
    let ahead = git(&repo, &["rev-list", "--count", "upstream..HEAD"]);
    let behind = git(&repo, &["rev-list", "--count", "HEAD..upstream"]);
    let upstream = json!({
        "ahead": ahead.trim().parse::<u64>().expect("ahead count"),
        "behind": behind.trim().parse::<u64>().expect("behind count")
    });
    handle_command(&mut workspace, &registry, Command::RefreshGitChanges).expect("request refresh");
    let (attached_generation, attached) = wait_for_window(&events, &mut workspace, tab, |result| {
        result["git"]["state"] == "current"
            && result["git"]["branch"] == "fixture"
            && result["git"]["ahead_behind"] == upstream
    });
    assert!(attached_generation > ignore_generation);
    assert!(attached["git"].get("detached_commit").is_none());
    let (checked_generation, checked) = if marker(&attached, "ignored") == "ignored" {
        (attached_generation, attached)
    } else {
        wait_for_window(&events, &mut workspace, tab, |result| {
            result["git"]["state"] == "current" && marker(result, "ignored") == "ignored"
        })
    };

    std::fs::write(repo.join(".git").join("index"), "broken index").expect("break fixture index");
    handle_command(&mut workspace, &registry, Command::RefreshGitChanges).expect("request refresh");
    let (stale_generation, stale) = wait_for_window(&events, &mut workspace, tab, |result| {
        result["git"]["state"] == "stale"
    });
    assert!(stale_generation > checked_generation);
    assert_eq!(stale["git"]["markers"], checked["git"]["markers"]);

    handle_command(
        &mut workspace,
        &registry,
        Command::SetGitEnabled { enabled: false },
    )
    .expect("disable Git");
    let (disabled_generation, _) = wait_for_window(&events, &mut workspace, tab, |result| {
        result.get("git").is_none()
    });
    assert!(disabled_generation > stale_generation);
}

#[test]
fn disabled_local_and_enabled_nonlocal_windows_omit_git() {
    let temp = tempfile::tempdir().expect("temp dir");
    let settings = temp.path().join("settings.toml");
    let mut local = workspace(
        Arc::new(LocalProvider::new(temp.path().into())),
        &settings,
        false,
    );
    let tab = local.column(PaneSide::Left).active().id();
    assert!(window(&mut local, tab).get("git").is_none());
    let mut nonlocal = workspace(
        Arc::new(FakeVfs::builder().dir("/").file("/file", 0).build()),
        &settings,
        true,
    );
    let tab = nonlocal.column(PaneSide::Left).active().id();
    assert!(window(&mut nonlocal, tab).get("git").is_none());
}

#[test]
fn aliased_directory_gets_marks_from_its_worktree() {
    let temp = tempfile::tempdir().expect("temp dir");
    let repo = temp.path().join("repo");
    let folder = repo.join("nested");
    let alias = temp.path().join("alias");
    std::fs::create_dir_all(&folder).expect("nested folder");
    git(&repo, &["init", "-b", "fixture"]);
    std::fs::write(folder.join("aliased"), "new").expect("untracked file");
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&alias)
        .arg(&folder)
        .output()
        .expect("create junction")
        .status
        .success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder, &alias).expect("create symlink");

    let mut workspace = workspace(
        Arc::new(LocalProvider::new(alias)),
        &temp.path().join("settings.toml"),
        true,
    );
    let tab = workspace.column(PaneSide::Left).active().id();
    let events = workspace.subscribe();
    assert_eq!(window(&mut workspace, tab)["git"]["state"], "pending");
    next_invalidation(&events, tab);
    let current = window(&mut workspace, tab);
    assert_eq!(current["git"]["state"], "current");
    assert_eq!(current["git"]["branch"], "fixture");
    assert!(current["git"].get("detached_commit").is_none());
    assert!(current["git"].get("ahead_behind").is_none());
    assert_eq!(
        marker(&current, "aliased"),
        &json!({"change":{"index":"?","worktree":"?","conflicted":false}})
    );
}
