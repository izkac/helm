use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub original: Option<PathBuf>,
    pub markers: [u8; 2],
    pub conflict: bool,
    pub can_jump: bool,
}

#[derive(Debug, Default)]
pub struct Status {
    pub branch: Option<String>,
    pub oid: Option<String>,
    pub ahead_behind: Option<(u64, u64)>,
    pub changes: Vec<Change>,
    pub marker_index: Option<MarkerIndex>,
}

impl PartialEq for Status {
    fn eq(&self, other: &Self) -> bool {
        self.branch == other.branch
            && self.oid == other.oid
            && self.ahead_behind == other.ahead_behind
            && self.changes == other.changes
            && self.marker_index == other.marker_index
    }
}

impl Eq for Status {}

pub fn discover(directory: &Path, cancel: &AtomicBool) -> io::Result<PathBuf> {
    rev_parse_path(directory, "--show-toplevel", cancel)
}

/// Per-worktree metadata, including a linked worktree's own HEAD and index.
pub fn git_dir(root: &Path, cancel: &AtomicBool) -> io::Result<PathBuf> {
    rev_parse_path(root, "--absolute-git-dir", cancel)
}

fn rev_parse_path(directory: &Path, arg: &str, cancel: &AtomicBool) -> io::Result<PathBuf> {
    let output = git(directory, &["rev-parse", arg], cancel)?;
    let root = output.strip_suffix(b"\n").ok_or_else(invalid_record)?;
    #[cfg(windows)]
    let root = root.strip_suffix(b"\r").unwrap_or(root);
    std::fs::canonicalize(path(root)?)
}

/// Cheap filesystem pre-check for `discover_optional`: because [`git_command`]
/// clears all `GIT_*` environment overrides, `git rev-parse --show-toplevel`
/// can only succeed when some ancestor of `directory` contains a `.git` entry
/// (directory or gitdir link file) and `directory` itself is not inside `.git`.
fn has_git_ancestor(directory: &Path) -> bool {
    for ancestor in directory.ancestors() {
        if ancestor.file_name().is_some_and(|name| name == ".git") {
            return false;
        }
        if std::fs::symlink_metadata(ancestor.join(".git")).is_ok() {
            return true;
        }
    }
    false
}

/// Discover both the worktree root and absolute `.git` directory in one
/// `git rev-parse` invocation, saving a subprocess spawn on Windows.
///
/// Falls back to independent single-value `rev-parse` calls when the combined
/// output does not have exactly two lines (for example a legal Unix repository
/// path containing a literal newline).
pub fn discover_optional_with_git_dir(
    directory: &Path,
    cancel: &AtomicBool,
) -> io::Result<Option<(PathBuf, Option<PathBuf>)>> {
    if !has_git_ancestor(directory) {
        return Ok(None);
    }
    match git(
        directory,
        &["rev-parse", "--show-toplevel", "--absolute-git-dir"],
        cancel,
    ) {
        Ok(output) => {
            let trimmed = output.strip_suffix(b"\n").ok_or_else(invalid_record)?;
            let lines: Vec<&[u8]> = trimmed.split(|&b| b == b'\n').collect();
            if lines.len() == 2 {
                #[cfg(windows)]
                let top_raw = lines[0].strip_suffix(b"\r").unwrap_or(lines[0]);
                #[cfg(not(windows))]
                let top_raw = lines[0];
                #[cfg(windows)]
                let git_raw = lines[1].strip_suffix(b"\r").unwrap_or(lines[1]);
                #[cfg(not(windows))]
                let git_raw = lines[1];
                if let Ok(root) = path(top_raw).and_then(std::fs::canonicalize) {
                    let git_dir = path(git_raw)
                        .ok()
                        .and_then(|p| std::fs::canonicalize(p).ok());
                    return Ok(Some((root, git_dir)));
                }
            }
            // Ambiguous multi-line output (e.g. a legal Unix path containing
            // `\n`): fall back to unambiguous single-output invocations.
            let Some(root) = discover_optional(directory, cancel)? else {
                return Ok(None);
            };
            let git_dir = git_dir(&root, cancel).ok();
            Ok(Some((root, git_dir)))
        }
        Err(error)
            if error.kind() == io::ErrorKind::Other && {
                let reason = error.to_string();
                reason.starts_with("fatal: not a git repository")
                    || reason.starts_with("fatal: this operation must be run in a work tree")
            } =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Discover a worktree while distinguishing an ordinary directory from a
/// failure that the pane needs to report.
pub fn discover_optional(directory: &Path, cancel: &AtomicBool) -> io::Result<Option<PathBuf>> {
    if !has_git_ancestor(directory) {
        return Ok(None);
    }
    match discover(directory, cancel) {
        Ok(root) => Ok(Some(root)),
        Err(error)
            if error.kind() == io::ErrorKind::Other && {
                let reason = error.to_string();
                reason.starts_with("fatal: not a git repository")
                    || reason.starts_with("fatal: this operation must be run in a work tree")
            } =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Synchronously run a Git status scan for `root`.
pub fn scan(root: &Path, cancel: &AtomicBool) -> io::Result<Status> {
    scan_with_cancel(root, cancel)
}

fn scan_with_cancel(root: &Path, cancel: &AtomicBool) -> io::Result<Status> {
    let mut status = parse(&git(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
            "--renames",
        ],
        cancel,
    )?)?;
    let mut index = MarkerIndex::new(root, &status);
    if status
        .changes
        .iter()
        .any(|change| change.markers == *b"??" && change.path.components().count() > 1)
    {
        let collapsed = git(
            root,
            &[
                "ls-files",
                "-z",
                "--others",
                "--exclude-standard",
                "--directory",
                "--no-empty-directory",
            ],
            cancel,
        )?;
        for directory in collapsed
            .split(|&byte| byte == 0)
            .filter_map(|name| name.strip_suffix(b"/"))
        {
            index.mark_untracked_directory(&path(directory)?);
        }
    }
    status.marker_index = Some(index);
    Ok(status)
}

pub fn installed() -> bool {
    executable().is_some()
}

fn executable() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    std::env::split_paths(&path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|path| {
            let Ok(metadata) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            metadata.is_file()
        })
}

fn git(directory: &Path, args: &[&str], cancel: &AtomicBool) -> io::Result<Vec<u8>> {
    git_with_input(directory, args, cancel, None, None)
}

fn git_command(directory: &Path, args: &[&str]) -> io::Result<Command> {
    let executable = executable()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Git is unavailable"))?;
    let mut command = Command::new(executable);
    command
        .current_dir(directory)
        .args(args)
        // Discovery classifies Git's non-repository diagnostic.
        .env("LC_ALL", "C");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_NAMESPACE",
        "GIT_QUARANTINE_PATH",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(name);
    }
    Ok(command)
}

fn git_with_input(
    directory: &Path,
    args: &[&str],
    cancel: &AtomicBool,
    input: Option<Vec<u8>>,
    allowed_exit: Option<i32>,
) -> io::Result<Vec<u8>> {
    run_git(git_command(directory, args)?, cancel, input, allowed_exit)
}

/// Like [`git_with_input`], but never downloads an object a partial clone lacks.
///
/// Git before 2.45 stops at the `--no-lazy-fetch` option, but ignores a variable
/// it does not know. With no protocol allowed, those versions cannot download either.
fn git_no_fetch(
    directory: &Path,
    args: &[&str],
    cancel: &AtomicBool,
    input: Option<Vec<u8>>,
) -> io::Result<Vec<u8>> {
    let mut command = git_command(directory, args)?;
    command
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    run_git(command, cancel, input, None)
}

fn run_git(
    mut command: Command,
    cancel: &AtomicBool,
    input: Option<Vec<u8>>,
    allowed_exit: Option<i32>,
) -> io::Result<Vec<u8>> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let deadline = Instant::now() + Duration::from_secs(30);
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Git scan cancelled",
            ))
        } else if Instant::now() >= deadline {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Git scan timed out",
            ))
        } else {
            Ok(())
        }
    };
    check()?;
    let (mut child, group) = quickthorn_platform::shell::spawn_background_process(&mut command)?;
    let result = (|| {
        let stdout = read_pipe(child.stdout.take().ok_or_else(invalid_record)?)?;
        let stderr = read_pipe(child.stderr.take().ok_or_else(invalid_record)?)?;
        let stdin = input
            .map(|input| {
                let mut pipe = child.stdin.take().ok_or_else(invalid_record)?;
                pipe_worker("quickthorn-git-input", move || pipe.write_all(&input))
            })
            .transpose()?;
        // Service the pipes before reaping the child. On Unix its unreaped
        // PID keeps the private process group identifiable on cancellation.
        let output = collect_pipe(stdout, check)?;
        let errors = collect_pipe(stderr, check)?;
        let written = stdin.map(|pipe| collect_pipe(pipe, check)).transpose();
        loop {
            check()?;
            if let Some(status) = child.try_wait()? {
                return Ok((status, output, errors, written));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })();
    let (status, output, errors, written) = match result {
        Ok(completed) => completed,
        Err(error) => {
            let _ = group.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    if status.success() || allowed_exit.is_some_and(|code| status.code() == Some(code)) {
        written?;
        Ok(output)
    } else {
        Err(io::Error::other(String::from_utf8_lossy(&errors).trim()))
    }
}

fn read_pipe(mut pipe: impl Read + Send + 'static) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
    pipe_worker("quickthorn-git-output", move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).map(|_| bytes)
    })
}

fn pipe_worker<T: Send + 'static>(
    name: &str,
    operation: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<Receiver<io::Result<T>>> {
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _ = send.send(operation());
        })?;
    Ok(receive)
}

fn collect_pipe<T>(
    pipe: Receiver<io::Result<T>>,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<T> {
    loop {
        check()?;
        match pipe.recv_timeout(Duration::from_millis(10)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(invalid_record()),
        }
    }
}

fn invalid_record() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid Git status record")
}

fn path(bytes: &[u8]) -> io::Result<PathBuf> {
    if bytes.is_empty() {
        return Err(invalid_record());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        Ok(PathBuf::from(
            std::str::from_utf8(bytes).map_err(|_| invalid_record())?,
        ))
    }
}

fn relative_path(bytes: &[u8]) -> io::Result<(PathBuf, bool)> {
    let can_jump = cfg!(unix) || std::str::from_utf8(bytes).is_ok();
    let path = if can_jump {
        path(bytes)?
    } else {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    };
    if path
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        Ok((path, can_jump))
    } else {
        Err(invalid_record())
    }
}

fn parse(output: &[u8]) -> io::Result<Status> {
    let mut status = Status::default();
    let mut records = output
        .strip_suffix(&[0])
        .unwrap_or(output)
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        if let Some(head) = record.strip_prefix(b"# branch.head ") {
            status.branch = Some(String::from_utf8_lossy(head).into_owned());
            continue;
        }
        if let Some(oid) = record.strip_prefix(b"# branch.oid ") {
            status.oid = (!oid.is_empty() && oid.iter().all(u8::is_ascii_hexdigit))
                .then(|| String::from_utf8_lossy(oid).into_owned());
            continue;
        }
        if let Some(counts) = record.strip_prefix(b"# branch.ab +") {
            status.ahead_behind = parse_ahead_behind(counts);
            continue;
        }
        let fields = match record.first() {
            Some(b'#') => continue,
            Some(b'?') => 2,
            Some(b'1') => 9,
            Some(b'2') => 10,
            Some(b'u') => 11,
            _ => return Err(invalid_record()),
        };
        let mut parts = record.splitn(fields, |byte| *byte == b' ');
        let kind = parts.next().ok_or_else(invalid_record)?;
        let marker_field = parts.next().ok_or_else(invalid_record)?;
        let (markers, filename) = if kind == b"?" {
            (*b"??", marker_field)
        } else {
            (
                marker_field.try_into().map_err(|_| invalid_record())?,
                parts.nth(fields - 3).ok_or_else(invalid_record)?,
            )
        };
        let original = if kind == b"2" {
            Some(relative_path(records.next().ok_or_else(invalid_record)?)?.0)
        } else {
            None
        };
        let (path, can_jump) = relative_path(filename)?;
        status.changes.push(Change {
            path,
            can_jump,
            original,
            markers,
            conflict: kind == b"u",
        });
    }
    Ok(status)
}

fn parse_ahead_behind(counts: &[u8]) -> Option<(u64, u64)> {
    let (ahead, behind) = std::str::from_utf8(counts).ok()?.split_once(" -")?;
    Some((ahead.parse().ok()?, behind.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_utf8_does_not_hide_other_rows() {
        let status = parse(b"? bad-\xff-name\0? valid\0").unwrap();
        assert_eq!(status.changes.len(), 2);
        assert_eq!(status.changes[0].can_jump, cfg!(unix));
        assert_eq!(status.changes[1].path, Path::new("valid"));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert_eq!(
                status.changes[0].path.as_os_str().as_bytes(),
                b"bad-\xff-name"
            );
        }
    }

    #[test]
    fn parses_git_porcelain_records_with_spaces_and_original_paths() {
        let status = parse(
            b"# branch.head main\0\
            1 MM N... 100644 100644 100644 abc def mixed file\0\
            2 R. N... 100644 100644 100644 abc def R100 nested/new file\0old file\0\
            1 .D N... 100644 100644 000000 abc def deleted\0\
            u UU N... 100644 100644 100644 100644 abc def ghi conflict\0\
            ? nested/untracked file\0",
        )
        .unwrap();

        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.changes.len(), 5);
        assert_eq!(status.changes[0].markers, *b"MM");
        assert_eq!(status.changes[1].path, Path::new("nested/new file"));
        assert_eq!(
            status.changes[1].original.as_deref(),
            Some(Path::new("old file"))
        );
        assert_eq!(status.changes[2].markers, *b".D");
        assert!(status.changes[3].conflict);
        assert_eq!(status.changes[4].markers, *b"??");
    }

    #[test]
    fn has_git_ancestor_detects_worktree_and_rejects_git_dir_or_plain_dir() {
        let root = std::env::temp_dir().join(format!(
            "quickthorn-vcs-has-git-ancestor-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let plain = root.join("plain/nested");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(!has_git_ancestor(&plain));

        let repo = root.join("repo");
        let nested = repo.join("a/b");
        let inside_git = repo.join(".git/objects");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&inside_git).unwrap();
        assert!(has_git_ancestor(&repo));
        assert!(has_git_ancestor(&nested));
        assert!(!has_git_ancestor(&inside_git));

        let linked = root.join("linked");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(
            linked.join(".git"),
            "gitdir: ../repo/.git/worktrees/linked\n",
        )
        .unwrap();
        assert!(has_git_ancestor(&linked));

        let _ = std::fs::remove_dir_all(&root);
    }
}

mod ancestry;
pub mod file;
mod ignore;
mod ignore_query;
pub mod index;
pub mod latest;
mod markers;
pub mod revision;
mod scans;
pub mod worktrees;
pub use ancestry::{
    detect_ancestry, git_ancestor_root, svn_ancestor_root, VcsAncestry, VcsRootKind,
};
pub use ignore::IgnoreCache;
pub use ignore_query::IgnoreQuery;
pub use markers::{EntryMarker, MarkerIndex};
pub use scans::{Page, ScanState, Scans};
/// Refuse automated removal of tracked paths without running clean filters.
pub fn contains_tracked_files(
    tree: &std::path::Path,
    relative: &std::path::Path,
) -> std::io::Result<bool> {
    let relative = if relative.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        relative
    };
    let path = relative
        .to_str()
        .ok_or(std::io::ErrorKind::InvalidInput)?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let found = git_no_fetch(
        tree,
        &[
            "--no-optional-locks",
            "--git-dir=.git",
            "--work-tree=.",
            "-c",
            "core.fsmonitor=false",
            "--literal-pathspecs",
            "ls-files",
            "-z",
            "--",
            &path,
        ],
        &std::sync::atomic::AtomicBool::new(false),
        None,
    )?;
    Ok(!found.is_empty())
}

mod cleanup;
pub use cleanup::{cleanup_state, CleanupState};
pub mod svn;

#[cfg(test)]
mod file_history_tests;
#[cfg(test)]
mod file_tests;
#[cfg(test)]
mod git_test_repo;
#[cfg(test)]
mod ignore_query_tests;
#[cfg(test)]
mod ignore_tests;
#[cfg(test)]
mod marker_tests;
#[cfg(test)]
mod revision_tests;
