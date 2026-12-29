#![allow(clippy::unwrap_used)]

use quickthorn_vcs::svn;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "quickthorn svn {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn repository(&self) -> String {
        let repo = self.0.join("repo");
        checked(Command::new("svnadmin").arg("create").arg(&repo));
        let mut url = if cfg!(windows) { "file:///" } else { "file://" }.to_owned();
        for byte in repo.to_str().unwrap().replace('\\', "/").bytes() {
            if byte.is_ascii_alphanumeric() || b"/:-_.~".contains(&byte) {
                url.push(char::from(byte));
            } else {
                url.push_str(&format!("%{byte:02X}"));
            }
        }
        url
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn checked(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn svn_command(directory: &Path, args: &[&str]) -> Output {
    checked(
        Command::new("svn")
            .current_dir(directory)
            .args(args)
            .args(["--non-interactive", "--no-auth-cache"]),
    )
}

fn has_svn_tools() -> bool {
    let available = svn::installed() && Command::new("svnadmin").arg("--version").output().is_ok();
    if !available {
        eprintln!("Skipping real SVN test: svn and svnadmin are required");
    }
    available
}

#[test]
fn discovery_resolves_nested_working_copy_and_honors_cancellation() {
    if !has_svn_tools() {
        return;
    }
    let sandbox = Sandbox::new();
    let url = sandbox.repository();
    let root = sandbox.0.join("Café č copy");
    fs::create_dir(&root).unwrap();
    svn_command(&root, &["checkout", &url, "."]);
    let nested = root.join("nested folder");
    fs::create_dir(&nested).unwrap();
    svn_command(&root, &["add", "nested folder"]);

    let cancel = AtomicBool::new(false);
    assert_eq!(
        svn::discover(&nested, &cancel).unwrap(),
        root.canonicalize().unwrap()
    );
    let unversioned = nested.join("unversioned child");
    fs::create_dir(&unversioned).unwrap();
    assert_eq!(
        svn::discover(&unversioned, &cancel).unwrap(),
        root.canonicalize().unwrap()
    );
    cancel.store(true, Ordering::Release);
    assert!(matches!(
        svn::discover(&nested, &cancel),
        Err(svn::Error::Io(error)) if error.kind() == std::io::ErrorKind::Interrupted
    ));
}

#[test]
fn discovery_reports_a_missing_executable() {
    const CHILD: &str = "QUICKTHORN_SVN_TEST_WITHOUT_PATH";
    if std::env::var_os(CHILD).is_some() {
        assert!(!svn::installed());
        let error = svn::discover(Path::new("."), &AtomicBool::new(false)).unwrap_err();
        assert!(matches!(error, svn::Error::MissingExecutable));
        assert!(error.to_string().contains("command line client tools"));
        return;
    }

    checked(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "svn::discovery_reports_a_missing_executable"])
            .env(CHILD, "1")
            .env_remove("PATH"),
    );
}

#[test]
fn status_scans_real_mixed_revision_working_copy_through_canonical_root() {
    if !has_svn_tools() {
        return;
    }
    let sandbox = Sandbox::new();
    let url = sandbox.repository();
    let root = sandbox.0.join("Café č copy");
    fs::create_dir(&root).unwrap();
    svn_command(&root, &["checkout", &url, "."]);
    for name in ["changed.txt", "props.txt", "deleted.txt", "missing.txt"] {
        fs::write(root.join(name), "original").unwrap();
        svn_command(&root, &["add", name]);
    }
    svn_command(&root, &["commit", "-m", "Add files"]);
    let revision = |target| {
        let bytes = svn_command(&root, &["info", "--show-item", "revision", target]).stdout;
        String::from_utf8(bytes)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    let expected_range = revision(".")..=revision("changed.txt");
    assert!(expected_range.start() < expected_range.end());
    fs::write(root.join("changed.txt"), "edited").unwrap();
    fs::write(root.join("space & Café.txt"), "unversioned").unwrap();
    fs::remove_file(root.join("missing.txt")).unwrap();
    svn_command(&root, &["propset", "custom:test", "value", "props.txt"]);
    svn_command(&root, &["delete", "deleted.txt"]);

    let root = root.canonicalize().unwrap();
    let status = svn::scan(&root, &AtomicBool::new(false)).unwrap();
    assert_eq!(status.working_copy_root, root);
    assert_eq!(status.repository_url, url);
    assert_eq!(status.revision_range, expected_range);
    assert!(!status.partial);
    let expected = [
        ("changed.txt", "modified", "none"),
        ("props.txt", "normal", "modified"),
        ("deleted.txt", "deleted", "none"),
        ("missing.txt", "missing", "none"),
        ("space & Café.txt", "unversioned", "none"),
    ];
    assert_eq!(status.changes.len(), expected.len());
    for (path, item, props) in expected {
        let row = status
            .changes
            .iter()
            .find(|row| row.path == Path::new(path))
            .unwrap();
        assert_eq!((&*row.item, &*row.props), (item, props));
    }
}

#[test]
fn server_check_uses_real_repository_updates_and_lock_owners() {
    if !has_svn_tools() {
        return;
    }
    let sandbox = Sandbox::new();
    let url = sandbox.repository();
    svn_command(&sandbox.0, &["checkout", &url, "first"]);
    let first = sandbox.0.join("first");
    for name in ["changed.txt", "locked.txt"] {
        fs::write(first.join(name), "original").unwrap();
        svn_command(&first, &["add", name]);
    }
    svn_command(&first, &["commit", "-m", "Add files"]);
    svn_command(&sandbox.0, &["checkout", &url, "second"]);
    let second = sandbox.0.join("second");
    fs::write(second.join("changed.txt"), "new").unwrap();
    svn_command(&second, &["commit", "-m", "Edit file"]);
    let owner = "Fixture & Owner";
    svn_command(&second, &["lock", "--username", owner, "locked.txt"]);

    let cancel = AtomicBool::new(false);
    assert!(svn::scan(&first, &cancel).unwrap().changes.is_empty());
    let checked = svn::server_check(&first, &cancel).unwrap();
    let changed = checked
        .changes
        .iter()
        .find(|row| row.path == Path::new("changed.txt"))
        .unwrap();
    assert!(changed.repository.as_ref().unwrap().out_of_date());
    let locked = checked
        .changes
        .iter()
        .find(|row| row.path == Path::new("locked.txt"))
        .unwrap();
    assert_eq!(
        locked.repository.as_ref().unwrap().lock_owner.as_deref(),
        Some(owner)
    );
}
