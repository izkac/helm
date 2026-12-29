#![cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
#![allow(clippy::unwrap_used)] // Test fixture setup and assertions.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use serde_json::Value;

const LEASE: &str = ".quickthorn-lease.json";

fn managed(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command.args(["managed", "--config-dir"]).arg(config);
    command
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn run(command: &mut Command) -> String {
    stdout(command.output().unwrap())
}

fn expire_lease(folder: &Path) -> Value {
    let path = folder.join(LEASE);
    let mut lease: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    lease["created"] = "2000-01-01T00:00:00Z".into();
    fs::write(path, serde_json::to_vec_pretty(&lease).unwrap()).unwrap();
    lease
}

fn new_expired_folder(config: &Path, name: &str) -> PathBuf {
    let folder: Value = serde_json::from_str(&run(
        managed(config).args(["new", "tmp", "--why", name, "--json"])
    ))
    .unwrap();
    let path = PathBuf::from(folder["path"].as_str().unwrap());
    expire_lease(&path);
    path
}

fn exited_pid() -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("--help")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(child.wait().unwrap().success());
    pid.to_string()
}

struct RunningChild(Child);

impl RunningChild {
    fn in_folder(folder: &Path) -> Self {
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("ping.exe");
            command.args(["-n", "120", "127.0.0.1"]);
            command
        };
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sleep");
            command.arg("120");
            command
        };
        Self(
            command
                .current_dir(folder)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}

impl Drop for RunningChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn link_outside(folder: &Path, outside: &Path) {
    #[cfg(windows)]
    {
        // The target is two levels up from the managed child folder.
        run(Command::new("cmd.exe").current_dir(folder).args([
            "/D",
            "/C",
            "mklink",
            "/J",
            "junction",
            r"..\..\outside",
        ]));
        assert_eq!(
            folder.join("junction").canonicalize().unwrap(),
            outside.canonicalize().unwrap()
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside, folder.join("symlink")).unwrap();
}

fn git_available() -> bool {
    match Command::new("git").arg("--version").output() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Skipping the dirty worktree fixture because Git is not installed.");
            false
        }
        result => {
            stdout(result.unwrap());
            true
        }
    }
}

fn dirty_worktree(folder: &Path, git_config: &Path) {
    let repo = folder.join("worktree");
    fs::create_dir(&repo).unwrap();
    run(Command::new("git")
        .current_dir(&repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", git_config)
        .args([
            "-c",
            "user.name=Quickthorn test",
            "-c",
            "user.email=quickthorn@example.test",
            "init",
            "--quiet",
            "--template=",
        ]));
    fs::write(repo.join("uncommitted.txt"), b"keep this work").unwrap();
}

fn tree_hash(path: &Path) -> u64 {
    let metadata = fs::symlink_metadata(path).unwrap();
    let kind = metadata.file_type();
    #[cfg(windows)]
    let is_link = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(unix)]
    let is_link = kind.is_symlink();

    let mut hash = DefaultHasher::new();
    path.file_name().hash(&mut hash);
    kind.hash(&mut hash);
    metadata.len().hash(&mut hash);
    metadata.modified().unwrap().hash(&mut hash);
    if is_link {
        fs::read_link(path).unwrap().hash(&mut hash);
    } else if kind.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(path).unwrap().map(Result::unwrap).collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            tree_hash(&entry.path()).hash(&mut hash);
        }
    } else {
        fs::read(path).unwrap().hash(&mut hash);
    }
    hash.finish()
}

#[test]
fn plan_quarantines_only_the_expired_session_and_leaves_the_tree_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();
    run(managed(&config)
        .args([
            "config", "add-root", "fixture", "--mode", "allocate", "--path",
        ])
        .arg(&root));
    run(managed(&config).args(["config", "set", "sessions.root", "fixture"]));

    // An exited PID leaves no live owner. The default would record this test process.
    let session: Value = serde_json::from_str(&run(managed(&config).args([
        "env",
        "--shell",
        "json",
        "--pid",
        &exited_pid(),
    ])))
    .unwrap();
    let session = PathBuf::from(session["path"].as_str().unwrap());
    let lease = expire_lease(&session);
    assert!(lease["pid"].is_null());
    let payload = session.join("data.txt");
    fs::write(&payload, b"preserve these bytes").unwrap();
    #[cfg(unix)]
    {
        // Clear the planner's recent-mtime grace period without waiting.
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        for path in [&payload, &session.join(LEASE), &session] {
            fs::File::open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(old))
                .unwrap();
        }
    }

    let pinned = new_expired_folder(&config, "pinned");
    run(managed(&config).arg("pin").arg(&pinned));
    let busy = new_expired_folder(&config, "busy");
    let linked = new_expired_folder(&config, "linked");
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("outside.txt"), b"outside the managed root").unwrap();
    link_outside(&linked, &outside);

    let copied = root.join("copied");
    fs::create_dir(&copied).unwrap();
    fs::copy(session.join(LEASE), copied.join(LEASE)).unwrap();

    let mut kept = vec![
        (&pinned, "pins"),
        (&busy, "in_use"),
        (&linked, "confinement"),
    ];
    let git_config = temp.path().join("empty.gitconfig");
    fs::write(&git_config, b"").unwrap();
    let dirty = git_available().then(|| {
        let folder = new_expired_folder(&config, "dirty");
        dirty_worktree(&folder, &git_config);
        folder
    });
    if let Some(folder) = &dirty {
        kept.push((folder, "git"));
    }

    let mut child = RunningChild::in_folder(&busy);
    let hashes = || [tree_hash(&root), tree_hash(&config), tree_hash(&outside)];
    let before = hashes();
    let plan_path = temp.path().join("saved plan.json");
    let json = run(managed(&config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &git_config)
        .args(["plan", "--json", "--out"])
        .arg(&plan_path));
    assert_eq!(hashes(), before, "planning changed the fixture");
    assert!(child.0.try_wait().unwrap().is_none());
    let saved = fs::read(plan_path).unwrap();
    assert_eq!(json.strip_suffix('\n').unwrap().as_bytes(), saved);
    let plan: Value = serde_json::from_slice(&saved).unwrap();
    let folders = plan["folders"].as_array().unwrap();
    assert_eq!(folders.len(), kept.len() + 2, "{plan:#}");
    let folder = |path: &Path| {
        folders
            .iter()
            .find(|row| Path::new(row["path"].as_str().unwrap()).file_name() == path.file_name())
            .unwrap()
    };
    for (path, check) in kept {
        let row = folder(path);
        assert_eq!(row["verdict"], "keep", "{row:#}");
        assert_eq!(row["checks"]["lease"], "passed", "{row:#}");
        assert_eq!(row["checks"][check], "failed", "{row:#}");
    }
    let has_reason = |row: &Value, words: &str| {
        row["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason.as_str().unwrap().contains(words))
    };
    assert!(has_reason(
        folder(&busy),
        &format!("Running process {}", child.0.id())
    ));
    if let Some(path) = &dirty {
        assert!(has_reason(folder(path), "uncommitted"));
    }
    let copy_row = folder(&copied);
    assert_eq!(copy_row["verdict"], "report-only", "{copy_row:#}");
    assert_eq!(copy_row["checks"]["lease"], "failed", "{copy_row:#}");
    assert!(has_reason(copy_row, "path-mismatch"));
    let session_row = folder(&session);
    assert_eq!(session_row["verdict"], "quarantine", "{session_row:#}");
}
