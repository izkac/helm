//! Task 1.2 regressions for folder suggestions.
//! Each later task that implements the behaviour makes its test pass.
//!
//! These drive `quickthorn-cli workspace` with the planned `--suggestions-store`
//! flag and the frozen file name `folder-suggestions.toml`. The flag is not
//! implemented yet, so each test fails on the domain state the flag should
//! have produced.
#![allow(clippy::expect_used)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("quickthorn-sug-{label}-{n}-{}", std::process::id()));
        fs::create_dir_all(&root).expect("scratch");
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn outside_temp(name: &str) -> Scratch {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let parent = std::env::temp_dir();
    let base = if cfg!(windows) {
        parent.parent().unwrap_or(parent.as_path()).to_path_buf()
    } else {
        // The folder above `/tmp` is `/`, where an ordinary user cannot write.
        PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
    };
    let root = base.join(format!("quickthorn-sug-{name}-{n}-{}", std::process::id()));
    fs::create_dir_all(&root).expect("durable folder");
    Scratch { root }
}

fn child_dir(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    fs::create_dir_all(&path).expect("child folder");
    path
}

fn canonical(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).expect("canonical"))
        .expect("vfs path")
        .display()
}

fn navigate_line(path: &Path) -> String {
    let encoded = serde_json::to_string(&canonical(path)).expect("json path");
    format!("navigate {encoded}\n")
}

fn write_settings(path: &Path, folder_suggestions: bool) {
    let body = format!(
        "version = 1\n\n[navigation]\nrecord_recent_folders = true\n\
         folder_suggestions = {folder_suggestions}\n\
         suggest_network_folders = false\n\
         suggest_removable_folders = false\n"
    );
    fs::write(path, body).expect("settings");
}

fn workspace(
    root: &Path,
    environment: &Path,
    settings: &Path,
    hotlist: &Path,
    session: &Path,
    suggestions: &Path,
    drives: Option<&Path>,
) -> Command {
    let home = environment.join("home");
    let config = environment.join("config");
    let data = environment.join("data");
    let local_data = environment.join("local-data");
    for directory in [&home, &config, &data, &local_data] {
        fs::create_dir_all(directory).expect("isolated env");
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .env_clear()
        .envs(
            ["SystemRoot", "TEMP", "TMP", "TMPDIR"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_DATA_HOME", &data)
        .env("LOCALAPPDATA", &local_data)
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--settings-store")
        .arg(settings)
        .arg("--hotlist-store")
        .arg(hotlist)
        .arg("--session-store")
        .arg(session)
        .arg("--connections-store")
        .arg(environment.join("connections.toml"))
        .arg("--suggestions-store")
        .arg(suggestions)
        .arg("--no-auto-reconnect")
        .arg("--fake-credentials")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(drives) = drives {
        command.arg("--drives-fixture").arg(drives);
    }
    command
}

fn run(mut command: Command, script: &str) -> Output {
    let mut child = command
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("script");
    child.wait_with_output().expect("quickthorn-cli exit")
}

fn folder_paths(output: &Output) -> Vec<String> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .find_map(|line| {
            let json = line.strip_prefix("folders: ")?;
            let page: quickthorn_api::FolderSearchWindow = serde_json::from_str(json).ok()?;
            Some(
                page.rows
                    .iter()
                    .map(|row| row.path.as_str().to_string())
                    .collect(),
            )
        })
        .unwrap_or_default()
}

fn failure_detail(output: &Output) -> String {
    format!(
        "status {:?} stderr {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    )
}

fn suggestions_file(dir: &Path) -> PathBuf {
    dir.join("folder-suggestions.toml")
}

/// A visited local folder is still in the store and in a fresh process's folder query.
#[test]
fn visits_survive_a_fresh_workspace() {
    let scratch = Scratch::new("visits");
    let folders = outside_temp("visits");
    let eligible = child_dir(&folders.root, "elig-visited");
    let settings = scratch.path("settings.toml");
    let hotlist = scratch.path("hotlist.toml");
    let suggestions = suggestions_file(&scratch.root);
    write_settings(&settings, true);

    let first = run(
        workspace(
            &folders.root,
            &scratch.path("env-1"),
            &settings,
            &hotlist,
            &scratch.path("session-1.toml"),
            &suggestions,
            None,
        ),
        &navigate_line(&eligible),
    );
    let stored = fs::read_to_string(&suggestions).unwrap_or_default();
    assert!(
        stored.contains("elig-visited"),
        "visits must survive a fresh workspace: elig-visited must be stored in \
         folder-suggestions.toml. body={stored:?} {}",
        failure_detail(&first)
    );

    let second = run(
        workspace(
            &folders.root,
            &scratch.path("env-2"),
            &settings,
            &hotlist,
            &scratch.path("session-2.toml"),
            &suggestions,
            None,
        ),
        "query folders\n",
    );
    let paths = folder_paths(&second);
    assert!(
        paths.iter().any(|path| path.contains("elig-visited")),
        "visits must survive a fresh workspace: a new process's folder query \
         must list elig-visited. paths={paths:?} {}",
        failure_detail(&second)
    );
}

/// Saved favorite order stays put, and the learned folder follows them.
#[test]
fn suggested_appears_after_favorites_without_reordering_them() {
    let scratch = Scratch::new("order");
    let folders = outside_temp("order");
    let fav_a = child_dir(&folders.root, "fav-a");
    let fav_b = child_dir(&folders.root, "fav-b");
    let eligible = child_dir(&folders.root, "elig-after");
    let settings = scratch.path("settings.toml");
    let hotlist = scratch.path("hotlist.toml");
    let suggestions = suggestions_file(&scratch.root);
    write_settings(&settings, true);

    let recorded = run(
        workspace(
            &folders.root,
            &scratch.path("env-1"),
            &settings,
            &hotlist,
            &scratch.path("session-1.toml"),
            &suggestions,
            None,
        ),
        &format!(
            "{}exec hotlist.add\n{}exec hotlist.add\n{}",
            navigate_line(&fav_a),
            navigate_line(&fav_b),
            navigate_line(&eligible)
        ),
    );
    let stored = fs::read_to_string(&suggestions).unwrap_or_default();
    assert!(
        stored.contains("elig-after"),
        "Suggested must appear after favorites without reordering them: \
         elig-after must be stored in folder-suggestions.toml. body={stored:?} {}",
        failure_detail(&recorded)
    );

    let queried = run(
        workspace(
            &folders.root,
            &scratch.path("env-2"),
            &settings,
            &hotlist,
            &scratch.path("session-2.toml"),
            &suggestions,
            None,
        ),
        "query folders\n",
    );
    let paths = folder_paths(&queried);
    let fav_a_at = paths.iter().position(|path| path.contains("fav-a"));
    let fav_b_at = paths.iter().position(|path| path.contains("fav-b"));
    let suggested_at = paths.iter().position(|path| path.contains("elig-after"));
    assert!(
        fav_a_at.is_some()
            && fav_b_at.is_some_and(|index| fav_a_at.is_some_and(|first| index > first))
            && suggested_at.is_some_and(|index| fav_b_at.is_some_and(|second| index > second)),
        "Suggested must appear after favorites without reordering them: \
         fav-a, then fav-b, then elig-after. paths={paths:?} {}",
        failure_detail(&queried)
    );
}

/// Ordinary local folders are stored. Temp, network and removable folders are not.
#[test]
fn temp_network_and_removable_folders_are_never_written() {
    let scratch = Scratch::new("exclude");
    let folders = outside_temp("exclude");
    let eligible = child_dir(&folders.root, "elig-local");
    let network = child_dir(&folders.root, "net-share");
    let removable = child_dir(&folders.root, "rem-disk");
    let temp_root = child_dir(
        &std::env::temp_dir(),
        &format!(
            "quickthorn-sug-temp-{}-{}",
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
            std::process::id()
        ),
    );
    let temp_guard = Scratch {
        root: temp_root.clone(),
    };
    let settings = scratch.path("settings.toml");
    let suggestions = suggestions_file(&scratch.root);
    let drives = scratch.path("drives.json");
    write_settings(&settings, true);
    let fixture = serde_json::json!([
        {"root": eligible, "label": "local", "kind": "local", "access": "reachable", "media": "fixed"},
        {"root": network, "label": "network", "kind": "network", "access": "reachable"},
        {"root": removable, "label": "removable", "kind": "local", "access": "reachable", "media": "removable"},
        {"root": temp_root, "label": "temp", "kind": "local", "access": "reachable", "media": "fixed"}
    ]);
    fs::write(&drives, serde_json::to_string(&fixture).expect("fixture")).expect("drives");

    let recorded = run(
        workspace(
            &folders.root,
            &scratch.path("env-1"),
            &settings,
            &scratch.path("hotlist.toml"),
            &scratch.path("session-1.toml"),
            &suggestions,
            Some(&drives),
        ),
        &format!(
            "{}{}{}{}",
            navigate_line(&eligible),
            navigate_line(&network),
            navigate_line(&removable),
            navigate_line(&temp_root)
        ),
    );
    let stored = fs::read_to_string(&suggestions).unwrap_or_default();
    assert!(
        stored.contains("elig-local")
            && !stored.contains("net-share")
            && !stored.contains("rem-disk")
            && !stored.contains(temp_root.file_name().and_then(|n| n.to_str()).unwrap_or("")),
        "temp, network and removable folders must never be written; an ordinary \
         local folder must be. folder-suggestions.toml should contain elig-local \
         only. body={stored:?} {}",
        failure_detail(&recorded)
    );
    drop(temp_guard);
}

/// Garbage is moved aside once, and the live store starts empty.
#[test]
fn corrupt_file_starts_empty_with_a_backup() {
    let scratch = Scratch::new("corrupt");
    let folders = outside_temp("corrupt");
    let suggestions = suggestions_file(&scratch.root);
    let backup = scratch.path("folder-suggestions.corrupt.toml");
    let marker = "CORRUPT-MARKER-quickthorn-suggestions";
    fs::write(&suggestions, format!("this is not toml {marker} {{")).expect("corrupt store");
    write_settings(&scratch.path("settings.toml"), true);

    let opened = run(
        workspace(
            &folders.root,
            &scratch.path("env-1"),
            &scratch.path("settings.toml"),
            &scratch.path("hotlist.toml"),
            &scratch.path("session-1.toml"),
            &suggestions,
            None,
        ),
        "query folders\n",
    );
    let live = fs::read_to_string(&suggestions).unwrap_or_default();
    let backed = fs::read_to_string(&backup).unwrap_or_default();
    assert!(
        backed.contains(marker) && !live.contains(marker),
        "a corrupt folder-suggestions.toml must be moved to \
         folder-suggestions.corrupt.toml and the store must start empty. \
         backup={backed:?} live={live:?} {}",
        failure_detail(&opened)
    );
}

/// Turning suggestions off removes the store, its backup and its temp sibling.
#[test]
fn turning_suggestions_off_deletes_the_file() {
    let scratch = Scratch::new("off");
    let folders = outside_temp("off");
    let suggestions = suggestions_file(&scratch.root);
    let backup = scratch.path("folder-suggestions.corrupt.toml");
    let temporary = scratch.path("folder-suggestions.toml.0-0.tmp");
    fs::write(&suggestions, "path = \"/learned\"\n").expect("store");
    fs::write(&backup, "previous corrupt bytes").expect("backup");
    fs::write(&temporary, "unfinished write").expect("temp sibling");
    write_settings(&scratch.path("settings.toml"), false);

    let opened = run(
        workspace(
            &folders.root,
            &scratch.path("env-1"),
            &scratch.path("settings.toml"),
            &scratch.path("hotlist.toml"),
            &scratch.path("session-1.toml"),
            &suggestions,
            None,
        ),
        "query folders\n",
    );
    assert!(
        !suggestions.exists() && !backup.exists() && !temporary.exists(),
        "turning folder suggestions off must delete folder-suggestions.toml, \
         folder-suggestions.corrupt.toml and temp siblings such as \
         folder-suggestions.toml.0-0.tmp. store={} backup={} temp={} {}",
        suggestions.exists(),
        backup.exists(),
        temporary.exists(),
        failure_detail(&opened)
    );
}

/// 12.1 sweep regression (folder-suggestions spec, "Initial load failure
/// leaves browsing usable"): when the default suggestions path cannot be
/// resolved, `quickthorn-cli workspace` opens, browses and exits cleanly, with a
/// diagnostic. Before the fix the unresolved path aborted startup, which also
/// broke `folder_retry` (its child runs with a cleared environment).
#[test]
fn workspace_opens_when_the_default_suggestions_path_cannot_be_resolved() {
    let scratch = outside_temp("unresolved");
    let root = child_dir(&scratch.root, "root");
    let environment = child_dir(&scratch.root, "environment");
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .env_clear()
        .envs(
            ["SystemRoot", "TEMP", "TMP", "TMPDIR", "PATH"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .arg("workspace")
        .arg("--root")
        .arg(&root)
        .arg("--queue")
        .arg(child_dir(&environment, "queue"))
        .arg("--settings-store")
        .arg(environment.join("settings.toml"))
        .arg("--hotlist-store")
        .arg(environment.join("hotlist.toml"))
        .arg("--session-store")
        .arg(environment.join("session.toml"))
        .arg("--connections-store")
        .arg(environment.join("connections.toml"))
        .arg("--saved-searches-store")
        .arg(environment.join("saved-searches.json"))
        .arg("--no-auto-reconnect")
        .arg("--fake-credentials")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = run(command, "");
    assert!(output.status.success(), "{}", failure_detail(&output));
    if cfg!(windows) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("suggestions:") && stderr.contains("inactive for this process"),
            "{}",
            failure_detail(&output)
        );
    }
}
