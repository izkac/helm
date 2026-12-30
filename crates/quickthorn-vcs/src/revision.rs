//! Read-only Git revision VFS provider backed by `git ls-tree -z --long` and
//! a long-lived `git cat-file --batch` worker (ADR-0203).

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use quickthorn_platform::shell::BackgroundProcessGroup;
use quickthorn_vfs::{
    Capabilities, DirEntry, EntryAttributes, EntrySpecial, FileType, ListOptions, ListingStream,
    Metadata, MetadataExtras, ProviderKind, ReadHandle, ReadSource, Result as VfsResult, VPath,
    VfsError, VfsName, VfsProvider,
};

use crate::{
    collect_pipe, discover, git_command, invalid_record, path as decode_git_path, read_pipe,
};

/// Blobs up to this size are read immediately through the shared long-lived
/// `cat-file --batch` worker so the worker lock is never held across a
/// `ReadHandle`'s lifetime (preventing deadlock when two handles are open
/// simultaneously on the same revision). Larger blobs stream directly.
const INLINE_READ_LIMIT: u64 = 4 * 1024 * 1024;

/// Minimum and maximum byte sizes of a valid Git LFS v1 pointer file.
const LFS_POINTER_MIN_BYTES: u64 = 100;
const LFS_POINTER_MAX_BYTES: u64 = 1024;

const LFS_VERSION_HEADER: &str = "version https://git-lfs.github.com/spec/v1";

/// Resolved commit identity for an open Git revision route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRevision {
    pub repo_root: PathBuf,
    pub common_git_dir: PathBuf,
    pub commit_oid: String,
    pub short_oid: String,
    pub requested_ref: String,
}

/// Kind of selectable Git revision shown in the revision picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionRefKind {
    Branch,
    Tag,
    RemoteBranch,
    Commit,
}

/// One candidate entry for the revision picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionRef {
    pub kind: RevisionRefKind,
    pub name: String,
    pub oid: String,
    pub short_oid: String,
    pub summary: String,
}

/// Validate a user-supplied Git revision name before handing it to `git`.
pub fn validate_ref_name(requested_ref: &str) -> io::Result<&str> {
    let trimmed = requested_ref.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Enter a Git branch, tag, or commit ID.",
        ));
    }
    if trimmed.starts_with('-') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Git revision names cannot start with '-'.",
        ));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\0')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Git revision names cannot contain spaces or control characters.",
        ));
    }
    Ok(trimmed)
}

/// Validate a full Git SHA-1 (40 hex) or SHA-256 (64 hex) object ID.
pub fn validate_oid(oid: &str) -> io::Result<String> {
    let trimmed = oid.trim();
    if (trimmed.len() == 40 || trimmed.len() == 64)
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        Ok(trimmed.to_ascii_lowercase())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Git returned an unexpected object ID.",
        ))
    }
}

fn short_oid_of(oid: &str) -> String {
    oid.chars().take(8).collect()
}

fn run_git_no_fetch(directory: &Path, args: &[&str], cancel: &AtomicBool) -> io::Result<Vec<u8>> {
    let mut full_args = Vec::with_capacity(args.len() + 3);
    full_args.extend_from_slice(&["--no-optional-locks", "-c", "core.fsmonitor=false"]);
    full_args.extend_from_slice(args);

    let mut command = git_command(directory, &full_args)?;
    command
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Git revision command cancelled",
            ))
        } else if std::time::Instant::now() >= deadline {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Git revision command timed out",
            ))
        } else {
            Ok(())
        }
    };
    check()?;
    let (mut child, group) = quickthorn_platform::shell::spawn_background_process(&mut command)?;
    let outcome = (|| {
        let stdout = read_pipe(child.stdout.take().ok_or_else(invalid_record)?)?;
        let stderr = read_pipe(child.stderr.take().ok_or_else(invalid_record)?)?;
        let output = collect_pipe(stdout, check)?;
        let errors = collect_pipe(stderr, check)?;
        loop {
            check()?;
            if let Some(status) = child.try_wait()? {
                return Ok((status, output, errors));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    })();
    let (status, output, errors) = match outcome {
        Ok(completed) => completed,
        Err(error) => {
            let _ = group.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    if status.success() {
        Ok(output)
    } else {
        let message = String::from_utf8_lossy(&errors).trim().to_owned();
        Err(io::Error::other(if message.is_empty() {
            "Git command failed".to_owned()
        } else {
            message
        }))
    }
}

fn resolve_common_git_dir(repo_root: &Path, cancel: &AtomicBool) -> io::Result<PathBuf> {
    let out = run_git_no_fetch(repo_root, &["rev-parse", "--git-common-dir"], cancel)?;
    let raw = out.strip_suffix(b"\n").unwrap_or(&out);
    #[cfg(windows)]
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    let parsed = decode_git_path(raw)?;
    let full = if parsed.is_absolute() {
        parsed
    } else {
        repo_root.join(parsed)
    };
    std::fs::canonicalize(full)
}

/// Resolve a user-supplied branch, tag, or commit name to a fixed commit OID.
pub fn resolve_revision(
    directory: &Path,
    requested_ref: &str,
    cancel: &AtomicBool,
) -> io::Result<ResolvedRevision> {
    let requested = validate_ref_name(requested_ref)?;
    let repo_root = discover(directory, cancel)?;
    let common_git_dir = resolve_common_git_dir(&repo_root, cancel)?;
    let spec = format!("{requested}^{{commit}}");
    let out = run_git_no_fetch(
        &repo_root,
        &["rev-parse", "--verify", "--quiet", &spec],
        cancel,
    )
    .map_err(|err| {
        if matches!(
            err.kind(),
            io::ErrorKind::Interrupted | io::ErrorKind::TimedOut | io::ErrorKind::NotFound
        ) {
            err
        } else {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Git revision '{requested}' was not found."),
            )
        }
    })?;
    let text = String::from_utf8(out).map_err(|_| invalid_record())?;
    let commit_oid = validate_oid(&text)?;
    let short_oid = short_oid_of(&commit_oid);
    Ok(ResolvedRevision {
        repo_root,
        common_git_dir,
        commit_oid,
        short_oid,
        requested_ref: requested.to_owned(),
    })
}

/// List selectable branches, tags, remote branches, and recent commits for a
/// repository worktree.
pub fn list_revisions(
    directory: &Path,
    limit: usize,
    cancel: &AtomicBool,
) -> io::Result<Vec<RevisionRef>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let repo_root = discover(directory, cancel)?;
    let mut items = Vec::new();
    let refs_out = run_git_no_fetch(
        &repo_root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%00%(refname:short)%00%(objectname)%00%(objecttype)%00%(*objectname)%00%(subject)%01",
            "refs/heads",
            "refs/tags",
            "refs/remotes",
        ],
        cancel,
    )?;
    for record in refs_out.split(|&b| b == 0x01) {
        let record = record.strip_prefix(b"\n").unwrap_or(record);
        if record.is_empty() {
            continue;
        }
        if let Some(entry) = parse_for_each_ref_record(record) {
            items.push(entry);
            if items.len() >= limit {
                return Ok(items);
            }
        }
    }

    let remaining = limit.saturating_sub(items.len());
    if remaining == 0 {
        return Ok(items);
    }
    let log_out = run_git_no_fetch(
        &repo_root,
        &[
            "log",
            "-z",
            &format!("--max-count={remaining}"),
            "--format=%H%x1f%s",
        ],
        cancel,
    );
    if let Ok(log_bytes) = log_out {
        for record in log_bytes.split(|&b| b == 0) {
            if record.is_empty() {
                continue;
            }
            if let Some(entry) = parse_log_record(record) {
                items.push(entry);
                if items.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(items)
}

fn parse_for_each_ref_record(record: &[u8]) -> Option<RevisionRef> {
    let mut fields = record.split(|&b| b == 0);
    let full = std::str::from_utf8(fields.next()?).ok()?;
    let short_name = std::str::from_utf8(fields.next()?).ok()?;
    let obj_oid = std::str::from_utf8(fields.next()?).ok()?;
    let obj_type = std::str::from_utf8(fields.next()?).ok()?;
    let peeled_oid = std::str::from_utf8(fields.next()?).ok()?;
    let summary = String::from_utf8_lossy(fields.next().unwrap_or_default())
        .trim()
        .to_owned();

    let kind = if full.starts_with("refs/heads/") {
        RevisionRefKind::Branch
    } else if full.starts_with("refs/tags/") {
        RevisionRefKind::Tag
    } else if full.starts_with("refs/remotes/") {
        if short_name.ends_with("/HEAD") {
            return None;
        }
        RevisionRefKind::RemoteBranch
    } else {
        return None;
    };

    let commit_oid = if !peeled_oid.is_empty() {
        validate_oid(peeled_oid).ok()?
    } else if obj_type == "commit" {
        validate_oid(obj_oid).ok()?
    } else {
        return None;
    };

    Some(RevisionRef {
        kind,
        name: short_name.to_owned(),
        short_oid: short_oid_of(&commit_oid),
        oid: commit_oid,
        summary,
    })
}

fn parse_log_record(record: &[u8]) -> Option<RevisionRef> {
    let mut fields = record.splitn(2, |&b| b == 0x1f);
    let oid_raw = std::str::from_utf8(fields.next()?).ok()?.trim();
    let oid = validate_oid(oid_raw).ok()?;
    let summary = String::from_utf8_lossy(fields.next().unwrap_or_default())
        .trim()
        .to_owned();
    let short_oid = short_oid_of(&oid);
    Some(RevisionRef {
        kind: RevisionRefKind::Commit,
        name: short_oid.clone(),
        oid,
        short_oid,
        summary,
    })
}

#[derive(Debug, Clone)]
struct CachedEntry {
    name: VfsName,
    oid: String,
    missing_object: bool,
    metadata: Metadata,
}

#[derive(Debug)]
struct DirectoryListing {
    entries: Vec<CachedEntry>,
    by_name: HashMap<VfsName, usize>,
}

impl DirectoryListing {
    fn from_entries(entries: Vec<CachedEntry>) -> Self {
        let by_name = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.name.clone(), index))
            .collect();
        Self { entries, by_name }
    }

    fn get(&self, name: &VfsName) -> Option<&CachedEntry> {
        self.by_name
            .get(name)
            .and_then(|&idx| self.entries.get(idx))
    }
}

struct CatFileWorker {
    child: Child,
    group: BackgroundProcessGroup,
    stdin: Option<BufWriter<ChildStdin>>,
    stdout: BufReader<ChildStdout>,
    pid: u32,
}

impl CatFileWorker {
    fn spawn(repo_root: &Path) -> VfsResult<Self> {
        let mut command = git_command(
            repo_root,
            &[
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "cat-file",
                "--batch",
            ],
        )
        .map_err(io_to_vfs)?;
        command
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let (mut child, group) = quickthorn_platform::shell::spawn_background_process(&mut command)
            .map_err(io_to_vfs)?;
        let pid = child.id();
        let Some(stdin) = child.stdin.take() else {
            let _ = group.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Err(VfsError::Io {
                message: "git cat-file --batch stdin unavailable".to_owned(),
            });
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = group.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Err(VfsError::Io {
                message: "git cat-file --batch stdout unavailable".to_owned(),
            });
        };
        Ok(Self {
            child,
            group,
            stdin: Some(BufWriter::new(stdin)),
            stdout: BufReader::new(stdout),
            pid,
        })
    }

    fn send_query(&mut self, oid: &str) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "cat-file stdin closed"))?;
        stdin.write_all(oid.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }

    fn send_batch(&mut self, oids: &[&str]) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "cat-file stdin closed"))?;
        for oid in oids {
            stdin.write_all(oid.as_bytes())?;
            stdin.write_all(b"\n")?;
        }
        stdin.flush()
    }

    fn read_header(&mut self, path: &str, oid: &str) -> VfsResult<BatchHeader> {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).map_err(io_to_vfs)?;
        if read == 0 {
            return Err(VfsError::Io {
                message: "git cat-file --batch exited unexpectedly".to_owned(),
            });
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.ends_with(" missing") || trimmed.ends_with(" excluded") {
            return Err(VfsError::Unavailable {
                path: path.to_owned(),
                reason: format!(
                    "Git object {oid} is missing from the local repository; Quickthorn never fetches remote objects."
                ),
            });
        }
        let mut parts = trimmed.split(' ');
        let _returned_oid = parts.next();
        let kind = parts.next().unwrap_or("");
        let size = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| VfsError::Io {
                message: format!("unreadable git cat-file header: {trimmed}"),
            })?;
        Ok(BatchHeader {
            is_blob: kind == "blob",
            size,
        })
    }

    fn read_exact_blob(&mut self, size: u64) -> io::Result<Vec<u8>> {
        let len = usize::try_from(size)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "blob size overflow"))?;
        let mut bytes = vec![0u8; len];
        self.stdout.read_exact(&mut bytes)?;
        let mut lf = [0u8; 1];
        self.stdout.read_exact(&mut lf)?;
        Ok(bytes)
    }

    fn discard_bytes_and_newline(&mut self, size: u64) -> io::Result<()> {
        let mut remaining = size.saturating_add(1);
        let mut buf = [0u8; 4096];
        while remaining > 0 {
            let want = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
            self.stdout.read_exact(&mut buf[..want])?;
            remaining -= want as u64;
        }
        Ok(())
    }
}

impl Drop for CatFileWorker {
    fn drop(&mut self) {
        // Close stdin first so git exits cleanly on EOF, then terminate/reap.
        self.stdin.take();
        let _ = self.group.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct BatchHeader {
    is_blob: bool,
    size: u64,
}

struct BufferedReadSource {
    bytes: Vec<u8>,
    offset: usize,
}

impl ReadSource for BufferedReadSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> VfsResult<usize> {
        let remaining = self.bytes.len().saturating_sub(self.offset);
        if remaining == 0 {
            return Ok(0);
        }
        let take = remaining.min(buf.len());
        buf[..take].copy_from_slice(&self.bytes[self.offset..self.offset + take]);
        self.offset += take;
        Ok(take)
    }

    fn remaining_bytes(&self) -> Option<u64> {
        Some(self.bytes.len().saturating_sub(self.offset) as u64)
    }
}

struct StreamingCatFileSource {
    slot: Arc<Mutex<Option<CatFileWorker>>>,
    worker: Option<CatFileWorker>,
    remaining: u64,
    finished: bool,
}

impl ReadSource for StreamingCatFileSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> VfsResult<usize> {
        if self.finished || self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = usize::try_from(self.remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        let read_res = match self.worker.as_mut() {
            Some(worker) => worker.stdout.read(&mut buf[..want]),
            None => return Ok(0),
        };
        let read = match read_res {
            Ok(n) => n,
            Err(err) => {
                self.worker.take();
                return Err(io_to_vfs(err));
            }
        };
        if read == 0 {
            self.worker.take();
            return Err(VfsError::Io {
                message: "unexpected EOF while streaming Git blob".to_owned(),
            });
        }
        self.remaining -= read as u64;
        if self.remaining == 0 {
            let mut lf = [0u8; 1];
            let trailer_ok = self
                .worker
                .as_mut()
                .is_some_and(|worker| worker.stdout.read_exact(&mut lf).is_ok());
            if trailer_ok {
                self.finished = true;
                if let Some(done_worker) = self.worker.take() {
                    let mut guard = self
                        .slot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if guard.is_none() {
                        *guard = Some(done_worker);
                    }
                }
            } else {
                self.worker.take();
            }
        }
        Ok(read)
    }

    fn remaining_bytes(&self) -> Option<u64> {
        Some(self.remaining)
    }
}

/// Read-only `VfsProvider` exposing a fixed Git commit tree.
pub struct GitRevisionProvider {
    resolved: ResolvedRevision,
    source_id: String,
    dir_cache: Mutex<HashMap<Vec<VfsName>, Arc<DirectoryListing>>>,
    batch: Arc<Mutex<Option<CatFileWorker>>>,
    ls_tree_calls: AtomicU64,
}

impl GitRevisionProvider {
    /// Open a provider pinned to `requested_ref`, resolving it to a fixed commit.
    pub fn open_ref(
        directory: &Path,
        requested_ref: &str,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        let resolved = resolve_revision(directory, requested_ref, cancel)?;
        Ok(Self::from_resolved(resolved))
    }

    /// Open a provider directly from an already-resolved commit OID (for session restore).
    pub fn open_commit(
        repo_root: &Path,
        commit_oid: &str,
        requested_ref: &str,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        let requested_ref = validate_ref_name(requested_ref)?;
        let commit_oid = validate_oid(commit_oid)?;
        let canonical_root = discover(repo_root, cancel)?;
        let common_git_dir = resolve_common_git_dir(&canonical_root, cancel)?;
        let obj_type = run_git_no_fetch(&canonical_root, &["cat-file", "-t", &commit_oid], cancel)?;
        if std::str::from_utf8(&obj_type).map(str::trim) != Ok("commit") {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Git commit '{commit_oid}' is no longer available."),
            ));
        }
        let short_oid = short_oid_of(&commit_oid);
        let resolved = ResolvedRevision {
            repo_root: canonical_root,
            common_git_dir,
            commit_oid,
            short_oid,
            requested_ref: requested_ref.to_owned(),
        };
        Ok(Self::from_resolved(resolved))
    }

    fn from_resolved(resolved: ResolvedRevision) -> Self {
        let source_id = format!("git:{}", resolved.common_git_dir.to_string_lossy());
        Self {
            resolved,
            source_id,
            dir_cache: Mutex::new(HashMap::new()),
            batch: Arc::new(Mutex::new(None)),
            ls_tree_calls: AtomicU64::new(0),
        }
    }

    /// Resolved commit metadata for this provider.
    pub fn resolved(&self) -> &ResolvedRevision {
        &self.resolved
    }

    /// True if `relative` (slash-separated, no leading slash) exists as a
    /// directory in this revision.
    pub fn has_directory(&self, relative: &str) -> bool {
        let trimmed = relative.trim_matches('/');
        if trimmed.is_empty() {
            return true;
        }
        let vpath = match VPath::parse(&format!("/{trimmed}")) {
            Ok(path) => path,
            Err(_) => return false,
        };
        self.metadata(&vpath).is_ok_and(|meta| meta.is_dir())
    }

    /// PID of the currently running long-lived `cat-file --batch` child, if spawned.
    pub fn batch_worker_pid(&self) -> Option<u32> {
        let guard = self
            .batch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().map(|worker| worker.pid)
    }

    /// Number of `ls-tree` invocations performed by this provider (diagnostic/test hook).
    pub fn ls_tree_invocations(&self) -> u64 {
        self.ls_tree_calls.load(Ordering::Relaxed)
    }

    fn load_directory(
        &self,
        path: &VPath,
        cancel: &AtomicBool,
    ) -> VfsResult<Arc<DirectoryListing>> {
        let key = path.segments().to_vec();
        {
            let cache = self
                .dir_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(cached) = cache.get(&key) {
                return Ok(Arc::clone(cached));
            }
        }

        // If the parent directory is already cached, use its tree OID directly
        // and reject files/submodules/missing paths without spawning git.
        let tree_spec = if let Some((leaf, parent_segments)) = key.split_last() {
            let parent_entry = {
                let cache = self
                    .dir_cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                cache
                    .get(parent_segments)
                    .map(|parent| parent.get(leaf).cloned())
            };
            match parent_entry {
                Some(Some(entry)) if entry.metadata.is_dir() => entry.oid,
                Some(Some(_)) => {
                    return Err(VfsError::NotADirectory {
                        path: path.display(),
                    });
                }
                Some(None) => {
                    return Err(VfsError::NotFound {
                        path: path.display(),
                    });
                }
                None => format!("{}:{}", self.resolved.commit_oid, git_rel_path(&key)?),
            }
        } else {
            format!("{}^{{tree}}", self.resolved.commit_oid)
        };

        self.ls_tree_calls.fetch_add(1, Ordering::Relaxed);
        let raw = match run_git_no_fetch(
            &self.resolved.repo_root,
            &["ls-tree", "-z", "--long", &tree_spec],
            cancel,
        ) {
            Ok(out) => out,
            Err(err) if err.to_string().contains("promisor remote") => {
                list_partial_tree(&self.resolved.repo_root, &tree_spec, cancel)
                    .map_err(io_to_vfs)?
            }
            Err(err) => return Err(self.classify_ls_tree_error(path, err, cancel)),
        };

        let mut entries = parse_ls_tree(&raw)?;
        let lfs_complete = self.detect_lfs_pointers(&mut entries);
        let listing = Arc::new(DirectoryListing::from_entries(entries));

        if lfs_complete {
            let mut cache = self
                .dir_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.insert(key, Arc::clone(&listing));
        }
        Ok(listing)
    }

    fn classify_ls_tree_error(
        &self,
        path: &VPath,
        err: io::Error,
        cancel: &AtomicBool,
    ) -> VfsError {
        if err.kind() == io::ErrorKind::Interrupted {
            return io_to_vfs(err);
        }
        let message = err.to_string();
        if message.contains("not a tree object") {
            return VfsError::NotADirectory {
                path: path.display(),
            };
        }
        if let Some((leaf, parent_segments)) = path.segments().split_last() {
            let parent = VPath::from_segments(parent_segments.to_vec());
            if let Ok(listing) = self.load_directory(&parent, cancel) {
                return match listing.get(leaf) {
                    Some(entry) if !entry.metadata.is_dir() => VfsError::NotADirectory {
                        path: path.display(),
                    },
                    None => VfsError::NotFound {
                        path: path.display(),
                    },
                    _ => io_to_vfs(err),
                };
            }
        }
        if message.contains("Not a valid object name") || message.contains("does not exist") {
            VfsError::NotFound {
                path: path.display(),
            }
        } else {
            io_to_vfs(err)
        }
    }

    fn resolve_entry(&self, path: &VPath, cancel: &AtomicBool) -> VfsResult<CachedEntry> {
        let Some((leaf, parent_segments)) = path.segments().split_last() else {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        };
        let parent = VPath::from_segments(parent_segments.to_vec());
        let listing = self.load_directory(&parent, cancel)?;
        listing
            .get(leaf)
            .cloned()
            .ok_or_else(|| VfsError::NotFound {
                path: path.display(),
            })
    }

    fn detect_lfs_pointers(&self, entries: &mut [CachedEntry]) -> bool {
        let candidate_indices: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let is_regular_blob = entry.metadata.file_type == FileType::File
                    && !entry.metadata.is_submodule()
                    && !entry.missing_object
                    && (LFS_POINTER_MIN_BYTES..=LFS_POINTER_MAX_BYTES)
                        .contains(&entry.metadata.size);
                is_regular_blob.then_some(index)
            })
            .collect();
        if candidate_indices.is_empty() {
            return true;
        }

        let mut guard = self
            .batch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            match CatFileWorker::spawn(&self.resolved.repo_root) {
                Ok(worker) => *guard = Some(worker),
                Err(_) => return false,
            }
        }
        let Some(worker) = guard.as_mut() else {
            return false;
        };
        let oids: Vec<&str> = candidate_indices
            .iter()
            .map(|&idx| entries[idx].oid.as_str())
            .collect();
        if worker.send_batch(&oids).is_err() {
            *guard = None;
            return false;
        }
        for &idx in &candidate_indices {
            let oid = entries[idx].oid.clone();
            let header = match worker.read_header(&entries[idx].name.display(), &oid) {
                Ok(header) => header,
                Err(VfsError::Unavailable { .. }) => continue,
                Err(_) => {
                    *guard = None;
                    return false;
                }
            };
            if !header.is_blob || header.size > LFS_POINTER_MAX_BYTES {
                if worker.discard_bytes_and_newline(header.size).is_err() {
                    *guard = None;
                    return false;
                }
                continue;
            }
            let Ok(bytes) = worker.read_exact_blob(header.size) else {
                *guard = None;
                return false;
            };
            if let Some(special) = parse_lfs_pointer(&bytes) {
                if let Some(extras) = entries[idx].metadata.extras.as_deref_mut() {
                    extras.special = Some(special);
                }
            }
        }
        true
    }

    fn read_blob_inline(&self, path: &str, oid: &str, expected_size: u64) -> VfsResult<Vec<u8>> {
        let mut guard = self
            .batch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(CatFileWorker::spawn(&self.resolved.repo_root)?);
        }
        let Some(worker) = guard.as_mut() else {
            return Err(VfsError::Io {
                message: "cat-file worker unavailable".to_owned(),
            });
        };
        if let Err(err) = worker.send_query(oid) {
            *guard = None;
            return Err(io_to_vfs(err));
        }
        let header = match worker.read_header(path, oid) {
            Ok(header) => header,
            Err(err @ VfsError::Unavailable { .. }) => return Err(err),
            Err(err) => {
                *guard = None;
                return Err(err);
            }
        };
        if !header.is_blob {
            if worker.discard_bytes_and_newline(header.size).is_err() {
                *guard = None;
            }
            return Err(VfsError::NotRegularFile {
                path: path.to_owned(),
            });
        }
        if header.size != expected_size || header.size > INLINE_READ_LIMIT {
            *guard = None;
            return Err(VfsError::Io {
                message: format!(
                    "git blob {oid} reported {} bytes, expected {expected_size}",
                    header.size
                ),
            });
        }
        match worker.read_exact_blob(header.size) {
            Ok(bytes) => Ok(bytes),
            Err(err) => {
                *guard = None;
                Err(io_to_vfs(err))
            }
        }
    }

    fn read_blob_streaming(&self, path: &str, oid: &str) -> VfsResult<ReadHandle> {
        let mut worker = {
            let mut guard = self
                .batch
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.take()
        };
        if worker.is_none() {
            worker = Some(CatFileWorker::spawn(&self.resolved.repo_root)?);
        }
        let Some(mut worker) = worker else {
            return Err(VfsError::Io {
                message: "cat-file worker unavailable".to_owned(),
            });
        };
        worker.send_query(oid).map_err(io_to_vfs)?;
        let header = worker.read_header(path, oid)?;
        if !header.is_blob {
            return Err(VfsError::NotRegularFile {
                path: path.to_owned(),
            });
        }
        Ok(ReadHandle::new(Box::new(StreamingCatFileSource {
            slot: Arc::clone(&self.batch),
            worker: Some(worker),
            remaining: header.size,
            finished: false,
        })))
    }
}

impl VfsProvider for GitRevisionProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GitRevision
    }

    fn content_identity_source(&self, _path: &VPath) -> Option<String> {
        Some(self.source_id.clone())
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            read: true,
            ..Capabilities::default()
        }
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> VfsResult<ListingStream> {
        let fallback_cancel = AtomicBool::new(false);
        let cancel = opts.cancel.as_deref().unwrap_or(&fallback_cancel);
        let listing = self.load_directory(path, cancel)?;
        let entries: Vec<DirEntry> = listing
            .entries
            .iter()
            .map(|entry| DirEntry {
                name: entry.name.clone(),
                metadata: entry.metadata.clone(),
            })
            .collect();
        Ok(ListingStream::from_entries(entries))
    }

    fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
        if path.segments().is_empty() {
            return Ok(Metadata {
                object_identity: None,
                file_type: FileType::Dir,
                is_hidden: false,
                attributes: EntryAttributes {
                    readonly: Some(true),
                    system: None,
                    executable: Some(false),
                },
                size: 0,
                mtime: None,
                extras: Some(Box::new(MetadataExtras {
                    content_identity: Some(self.resolved.commit_oid.clone()),
                    posix_mode: Some(0o040000),
                    special: None,
                })),
            });
        }
        let cancel = AtomicBool::new(false);
        let entry = self.resolve_entry(path, &cancel)?;
        Ok(entry.metadata)
    }

    fn read(&self, path: &VPath) -> VfsResult<ReadHandle> {
        let cancel = AtomicBool::new(false);
        let entry = self.resolve_entry(path, &cancel)?;
        let display = path.display();
        if entry.metadata.is_dir() {
            return Err(VfsError::IsADirectory { path: display });
        }
        if entry.metadata.is_submodule() {
            return Err(VfsError::NotRegularFile { path: display });
        }
        if entry.missing_object {
            return Err(VfsError::Unavailable {
                path: display,
                reason: format!(
                    "Git object {} is missing from the local repository; Quickthorn never fetches remote objects.",
                    entry.oid
                ),
            });
        }
        if entry.metadata.size <= INLINE_READ_LIMIT {
            let bytes = self.read_blob_inline(&display, &entry.oid, entry.metadata.size)?;
            Ok(ReadHandle::new(Box::new(BufferedReadSource {
                bytes,
                offset: 0,
            })))
        } else {
            self.read_blob_streaming(&display, &entry.oid)
        }
    }
}

/// `ls-tree --long` for a partial clone. Some Git versions end that command at
/// the first blob the clone lacks, where others print its size as `BAD`.
fn list_partial_tree(
    repo_root: &Path,
    tree_spec: &str,
    cancel: &AtomicBool,
) -> io::Result<Vec<u8>> {
    let objects = run_git_no_fetch(
        repo_root,
        &[
            "rev-list",
            "--objects",
            "--no-walk",
            "--missing=print",
            "--filter=tree:2",
            tree_spec,
        ],
        cancel,
    )?;
    let missing: HashSet<&[u8]> = objects
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"?"))
        .collect();

    let tree = run_git_no_fetch(repo_root, &["ls-tree", "-z", tree_spec], cancel)?;
    let mut records = Vec::new();
    let mut present = Vec::new();
    for record in tree.split(|&byte| byte == 0).filter(|r| !r.is_empty()) {
        let tab = record
            .iter()
            .position(|&byte| byte == b'\t')
            .ok_or_else(invalid_record)?;
        let (meta, name) = record.split_at(tab);
        let mut fields = meta.split(|&byte| byte == b' ').skip(1);
        let (kind, oid) = fields
            .next()
            .zip(fields.next())
            .ok_or_else(invalid_record)?;
        let is_blob = kind == b"blob";
        if is_blob && !missing.contains(oid) {
            present.extend_from_slice(oid);
            present.push(b'\n');
        }
        records.push((meta, name, oid, is_blob));
    }

    let sizes = if present.is_empty() {
        Vec::new()
    } else {
        crate::git_no_fetch(
            repo_root,
            &["cat-file", "--batch-check=%(objectname) %(objectsize)"],
            cancel,
            Some(present),
        )?
    };
    let sizes: HashMap<&[u8], &[u8]> = sizes
        .split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let space = line.iter().position(|&byte| byte == b' ')?;
            Some((&line[..space], &line[space + 1..]))
        })
        .collect();

    let mut long = Vec::new();
    for (meta, name, oid, is_blob) in records {
        let size: &[u8] = if is_blob {
            sizes.get(oid).copied().unwrap_or(b"BAD")
        } else {
            b"-"
        };
        long.extend_from_slice(meta);
        long.push(b' ');
        long.extend_from_slice(size);
        long.extend_from_slice(name);
        long.push(0);
    }
    Ok(long)
}

fn parse_ls_tree(raw: &[u8]) -> VfsResult<Vec<CachedEntry>> {
    let mut entries = Vec::new();
    for record in raw.split(|&byte| byte == 0).filter(|r| !r.is_empty()) {
        let Some(tab) = record.iter().position(|&b| b == b'\t') else {
            return Err(VfsError::Io {
                message: "invalid git ls-tree record (missing tab)".to_owned(),
            });
        };
        let meta_bytes = &record[..tab];
        let name_bytes = &record[tab + 1..];
        let meta_str = std::str::from_utf8(meta_bytes).map_err(|_| VfsError::Io {
            message: "non-UTF-8 git ls-tree metadata".to_owned(),
        })?;
        let mut fields = meta_str.split_whitespace();
        let (Some(mode_str), Some(kind_str), Some(oid_str), Some(size_str)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(VfsError::Io {
                message: format!("malformed git ls-tree metadata: {meta_str}"),
            });
        };
        let mode = u32::from_str_radix(mode_str, 8).map_err(|_| VfsError::Io {
            message: format!("invalid git ls-tree mode: {mode_str}"),
        })?;
        let oid = validate_oid(oid_str).map_err(io_to_vfs)?;
        let name = vfs_name_from_bytes(name_bytes)?;
        let is_hidden = name_bytes.starts_with(b".");

        let (file_type, size, missing_object, special) = match kind_str {
            "tree" => (FileType::Dir, 0, false, None),
            "commit" => (
                FileType::File,
                0,
                false,
                Some(EntrySpecial::GitSubmodule {
                    commit: oid.clone(),
                }),
            ),
            "blob" => {
                let (size, missing) = if size_str == "BAD" {
                    (0, true)
                } else if size_str == "-" {
                    (0, false)
                } else {
                    let parsed = size_str.parse::<u64>().map_err(|_| VfsError::Io {
                        message: format!("invalid git ls-tree size: {size_str}"),
                    })?;
                    (parsed, false)
                };
                let ft = if mode == 0o120000 {
                    FileType::Symlink { target: None }
                } else {
                    FileType::File
                };
                (ft, size, missing, None)
            }
            other => {
                return Err(VfsError::Io {
                    message: format!("unexpected git ls-tree object type: {other}"),
                });
            }
        };

        let is_file = file_type == FileType::File && special.is_none();
        let metadata = Metadata {
            object_identity: None,
            file_type,
            is_hidden,
            attributes: EntryAttributes {
                readonly: Some(true),
                system: None,
                executable: Some(is_file && (mode & 0o111) != 0),
            },
            size,
            mtime: None,
            extras: Some(Box::new(MetadataExtras {
                content_identity: Some(oid.clone()),
                posix_mode: Some(mode),
                special,
            })),
        };
        entries.push(CachedEntry {
            name,
            oid,
            missing_object,
            metadata,
        });
    }
    Ok(entries)
}

/// Parse a Git LFS v1 pointer blob. Returns `Some(EntrySpecial::GitLfsPointer)`
/// only when the blob matches the LFS v1 header, `oid sha256:<64 hex>`, and
/// `size <u64>` lines.
pub fn parse_lfs_pointer(bytes: &[u8]) -> Option<EntrySpecial> {
    if bytes.len() > LFS_POINTER_MAX_BYTES as usize {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim_end_matches('\r') != LFS_VERSION_HEADER {
        return None;
    }
    let mut oid: Option<String> = None;
    let mut size: Option<u64> = None;
    for raw in lines {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("oid sha256:") {
            if rest.len() == 64 && rest.bytes().all(|b| b.is_ascii_hexdigit()) {
                oid = Some(rest.to_ascii_lowercase());
            } else {
                return None;
            }
        } else if let Some(rest) = line.strip_prefix("size ") {
            size = Some(rest.parse::<u64>().ok()?);
        }
    }
    if oid.is_some() && size.is_some() {
        Some(EntrySpecial::GitLfsPointer { oid, size })
    } else {
        None
    }
}

fn vfs_name_from_bytes(bytes: &[u8]) -> VfsResult<VfsName> {
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return Err(VfsError::Io {
            message: "invalid entry name in git ls-tree output".to_owned(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(VfsName::from(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        let text = std::str::from_utf8(bytes).map_err(|_| VfsError::Io {
            message: "non-UTF-8 entry name in git ls-tree output".to_owned(),
        })?;
        Ok(VfsName::from(text))
    }
}

fn git_rel_path(segments: &[VfsName]) -> VfsResult<String> {
    let mut out = String::new();
    for (idx, seg) in segments.iter().enumerate() {
        let Some(text) = seg.as_os_str().to_str() else {
            return Err(VfsError::InvalidInput {
                message: "Git tree paths must be valid UTF-8 on this platform".to_owned(),
            });
        };
        if idx > 0 {
            out.push('/');
        }
        out.push_str(text);
    }
    Ok(out)
}

fn io_to_vfs(err: io::Error) -> VfsError {
    VfsError::Io {
        message: err.to_string(),
    }
}
