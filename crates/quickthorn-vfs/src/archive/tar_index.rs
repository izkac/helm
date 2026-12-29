//! Per-mount tar index lifecycle and forward member reads.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use super::tar::map_tar_io;
use super::tar_headers::{self, Limits, Member};
use super::tar_stream::{cancelled, Cursor, CHUNK};
use crate::{
    ArchiveKind, DirEntry, FileType, Metadata, ReadCancellation, ReadHandle, ReadSource, Result,
    VPath, VfsError, VfsName, VfsProvider,
};

/// Browse status of a mounted archive, including index progress when applicable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveIndexStatus {
    pub compressed_bytes: u64,
    pub archive_size: u64,
    pub members_found: usize,
    pub building: bool,
    pub udf_present: bool,
    pub failure: Option<VfsError>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    size: u64,
    mtime: Option<i64>,
}

type Index = Arc<Vec<Member>>;

#[derive(Default)]
pub(super) struct Cache {
    current: Mutex<Option<Arc<Build>>>,
    limits: Limits,
}

struct Lease {
    cancel: Option<ReadCancellation>,
}

impl Lease {
    fn is_live(&self) -> bool {
        !self.cancel.as_ref().is_some_and(|cancel| cancel())
    }
}

pub(super) struct Build {
    identity: Identity,
    waiters: Mutex<Waiters>,
    result: Mutex<Option<Result<Index>>>,
    ready: Condvar,
    compressed: Arc<AtomicU64>,
    found: AtomicUsize,
    cursor: Mutex<Option<Cursor>>,
}

impl Build {
    fn new(identity: Identity) -> Self {
        Self {
            identity,
            waiters: Mutex::default(),
            result: Mutex::default(),
            ready: Condvar::new(),
            compressed: Arc::default(),
            found: AtomicUsize::default(),
            cursor: Mutex::default(),
        }
    }

    fn has_waiters(&self) -> bool {
        self.waiters
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .has_waiters()
    }

    fn join(&self, lease: &Arc<Lease>) -> bool {
        let result = self.result.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(result) = result.as_ref() {
            return result.is_ok();
        }
        let mut waiters = self.waiters.lock().unwrap_or_else(|err| err.into_inner());
        if !waiters.has_waiters() {
            return false;
        }
        waiters.leases.push(Arc::downgrade(lease));
        true
    }
}

#[derive(Default)]
struct Waiters {
    leases: Vec<Weak<Lease>>,
    abandoned: bool,
}

impl Waiters {
    fn has_waiters(&mut self) -> bool {
        self.leases
            .retain(|lease| lease.upgrade().is_some_and(|lease| lease.is_live()));
        self.abandoned |= self.leases.is_empty();
        !self.abandoned
    }
}

impl Cache {
    pub fn get(
        &self,
        parent: &Arc<dyn VfsProvider + Send + Sync>,
        path: &VPath,
        kind: ArchiveKind,
        cancel: Option<ReadCancellation>,
    ) -> Result<(Index, Arc<Build>)> {
        let lease = Arc::new(Lease { cancel });
        if !lease.is_live() {
            return Err(cancelled());
        }
        let identity = identity(parent.as_ref(), path)?;
        let build = {
            let mut slot = self.current.lock().unwrap_or_else(|err| err.into_inner());
            if let Some(build) = slot
                .as_ref()
                .filter(|build| build.identity == identity && build.join(&lease))
            {
                Arc::clone(build)
            } else {
                let build = Arc::new(Build::new(identity));
                build
                    .waiters
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .leases
                    .push(Arc::downgrade(&lease));
                start(
                    Arc::clone(&build),
                    Arc::clone(parent),
                    path.clone(),
                    kind,
                    self.limits,
                )?;
                *slot = Some(Arc::clone(&build));
                build
            }
        };
        let mut result = build.result.lock().unwrap_or_else(|err| err.into_inner());
        while lease.is_live() {
            if let Some(result) = result.as_ref() {
                return result.clone().map(|index| (index, Arc::clone(&build)));
            }
            // Cancellation comes from the caller's listing session, independent of
            // the build. The decoder also polls the leases directly between reads.
            (result, _) = build
                .ready
                .wait_timeout(result, Duration::from_millis(10))
                .unwrap_or_else(|err| err.into_inner());
        }
        Err(cancelled())
    }

    pub fn invalidate(&self) {
        *self.current.lock().unwrap_or_else(|err| err.into_inner()) = None;
    }

    pub fn status(&self) -> Option<ArchiveIndexStatus> {
        let slot = self.current.lock().unwrap_or_else(|err| err.into_inner());
        let build = slot.as_ref()?;
        let result = build.result.lock().unwrap_or_else(|err| err.into_inner());
        Some(ArchiveIndexStatus {
            compressed_bytes: build.compressed.load(Ordering::Relaxed),
            archive_size: build.identity.size,
            members_found: build.found.load(Ordering::Relaxed),
            building: result.is_none(),
            udf_present: false,
            failure: result
                .as_ref()
                .and_then(|result| result.as_ref().err())
                .cloned(),
        })
    }
}

fn identity(parent: &dyn VfsProvider, path: &VPath) -> Result<Identity> {
    let metadata = parent.metadata(path)?;
    Ok(Identity {
        size: metadata.size,
        mtime: metadata.mtime,
    })
}

fn start(
    build: Arc<Build>,
    parent: Arc<dyn VfsProvider + Send + Sync>,
    path: VPath,
    kind: ArchiveKind,
    limits: Limits,
) -> Result<()> {
    std::thread::Builder::new()
        .name("quickthorn-tar-index".into())
        .spawn(move || {
            // A third-party decoder or parent provider can unwind. Complete the
            // build in that case too, so joined callers wake and a later call retries.
            let result = catch_unwind(AssertUnwindSafe(|| {
                let weak = Arc::downgrade(&build);
                let live =
                    Arc::new(move || weak.upgrade().is_some_and(|build| build.has_waiters()));
                let mut cursor = Cursor::open(
                    parent.as_ref(),
                    &path,
                    kind,
                    Arc::clone(&build.compressed),
                    Some(live),
                )?;
                let members = tar_headers::index(&mut cursor, limits, &path.display(), |count| {
                    build.found.store(count, Ordering::Relaxed);
                })?;
                if !build.has_waiters() {
                    return Err(cancelled());
                }
                if identity(parent.as_ref(), &path)? != build.identity {
                    return Err(VfsError::Other {
                        message: format!("archive changed during indexing: {}", path.display()),
                    });
                }
                Ok(Arc::new(members))
            }))
            .unwrap_or_else(|_| {
                Err(VfsError::Io {
                    message: format!("tar index worker stopped unexpectedly: {}", path.display()),
                })
            });
            *build.result.lock().unwrap_or_else(|err| err.into_inner()) = Some(result);
            build.ready.notify_all();
        })
        .map_err(|err| VfsError::Io {
            message: format!("cannot start tar index: {err}"),
        })?;
    Ok(())
}

pub(super) fn metadata(index: &[Member], path: &VPath, key: &str) -> Result<Metadata> {
    let (file, directory) = lookup(index, key);
    let hidden = path
        .segments()
        .last()
        .is_some_and(|name| name.display().starts_with('.'));
    if key.is_empty() || directory {
        let modified = exact(index, key)
            .find(|member| member.directory)
            .and_then(|member| member.mtime);
        Ok(entry_metadata(true, hidden, 0, modified))
    } else if let Some(file) = file {
        Ok(entry_metadata(false, hidden, file.size, file.mtime))
    } else {
        Err(VfsError::NotFound {
            path: path.display(),
        })
    }
}

pub(super) fn entries(index: &[Member], path: &VPath, key: &str) -> Result<Vec<DirEntry>> {
    if metadata(index, path, key)?.file_type != FileType::Dir {
        return Err(VfsError::NotADirectory {
            path: path.display(),
        });
    }

    let prefix = if key.is_empty() {
        String::new()
    } else {
        format!("{key}/")
    };
    let mut children = BTreeMap::new();
    for member in matching(index, &prefix) {
        let rest = &member.key[prefix.len()..];
        let (name, implied) = rest
            .split_once('/')
            .map_or((rest, false), |(name, _)| (name, true));
        let meta = if implied {
            entry_metadata(true, name.starts_with('.'), 0, None)
        } else {
            entry_metadata(
                member.directory,
                name.starts_with('.'),
                member.size,
                member.mtime,
            )
        };
        let entry = children.entry(name).or_insert_with(|| meta.clone());
        if meta.file_type == FileType::Dir
            && (entry.file_type != FileType::Dir || entry.mtime.is_none())
        {
            *entry = meta;
        }
    }
    Ok(children
        .into_iter()
        .map(|(name, metadata)| DirEntry {
            name: VfsName::from(name),
            metadata,
        })
        .collect())
}

pub(super) fn entry_metadata(
    directory: bool,
    is_hidden: bool,
    size: u64,
    mtime: Option<i64>,
) -> Metadata {
    Metadata {
        attributes: Default::default(),
        object_identity: None,
        file_type: if directory {
            FileType::Dir
        } else {
            FileType::File
        },
        is_hidden,
        size,
        mtime,
        extras: None,
    }
}

fn matching<'a, 'b: 'a>(
    index: &'a [Member],
    prefix: &'b str,
) -> impl Iterator<Item = &'a Member> + 'a {
    index[index.partition_point(|member| member.key.as_ref() < prefix)..]
        .iter()
        .take_while(move |member| member.key.starts_with(prefix))
}

fn exact<'a, 'b: 'a>(index: &'a [Member], key: &'b str) -> impl Iterator<Item = &'a Member> + 'a {
    matching(index, key).take_while(move |member| member.key.as_ref() == key)
}

fn lookup<'a>(index: &'a [Member], key: &str) -> (Option<&'a Member>, bool) {
    let start = index.partition_point(|member| member.key.as_ref() < key);
    let equal = &index[start..];
    let mut file = None;
    let mut directory = false;
    for member in equal.iter().take_while(|member| member.key.as_ref() == key) {
        if member.directory {
            directory = true;
        } else if file.is_none() {
            file = Some(member);
        }
    }
    directory |= matching(index, &format!("{key}/")).next().is_some();
    (file, directory)
}

pub(super) fn member(index: &[Member], path: &VPath, key: &str) -> Result<(u64, u64)> {
    let (file, directory) = lookup(index, key);
    if let Some(file) = file {
        return Ok((file.offset, file.size));
    }
    Err(if directory || key.is_empty() {
        VfsError::IsADirectory {
            path: path.display(),
        }
    } else {
        VfsError::NotFound {
            path: path.display(),
        }
    })
}

pub(super) fn read(
    build: Arc<Build>,
    parent: Arc<dyn VfsProvider + Send + Sync>,
    path: VPath,
    kind: ArchiveKind,
    (offset, size): (u64, u64),
    cancel: Option<ReadCancellation>,
) -> Result<ReadHandle> {
    if cancel.as_ref().is_some_and(|cancel| cancel()) {
        return Err(cancelled());
    }
    if identity(parent.as_ref(), &path)? != build.identity {
        return Err(VfsError::Other {
            message: format!("archive changed before member read: {}", path.display()),
        });
    }
    let local_path = (kind == ArchiveKind::Tar).then(|| parent.to_os_path(&path));
    let input = match local_path {
        Some(Ok(os_path)) => {
            let mut file =
                std::fs::File::open(os_path).map_err(|err| map_tar_io(&err, &path.display()))?;
            file.seek(SeekFrom::Start(offset))
                .map_err(|err| map_tar_io(&err, &path.display()))?;
            Input::File(file)
        }
        Some(Err(error)) if !matches!(error, VfsError::Unsupported { .. }) => return Err(error),
        _ => Input::Decoder(member_cursor(&build, parent.as_ref(), &path, kind, offset)?),
    };
    Ok(ReadHandle::new(Box::new(MemberSource {
        build,
        path,
        offset,
        remaining: size,
        input: Some(input),
        cancel,
    })))
}

fn member_cursor(
    build: &Build,
    parent: &dyn VfsProvider,
    path: &VPath,
    kind: ArchiveKind,
    offset: u64,
) -> Result<Cursor> {
    let mut slot = build.cursor.lock().unwrap_or_else(|err| err.into_inner());
    if slot
        .as_ref()
        .is_some_and(|cursor| cursor.position <= offset)
    {
        if let Some(cursor) = slot.take() {
            return Ok(cursor);
        }
    }
    drop(slot);
    Cursor::open(parent, path, kind, Arc::default(), None)
}

enum Input {
    File(std::fs::File),
    Decoder(Cursor),
}

struct MemberSource {
    build: Arc<Build>,
    path: VPath,
    offset: u64,
    remaining: u64,
    input: Option<Input>,
    cancel: Option<ReadCancellation>,
}

impl MemberSource {
    fn park_cursor(&mut self) {
        if let Some(Input::Decoder(cursor)) = self.input.take() {
            let mut slot = self
                .build
                .cursor
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            if slot
                .as_ref()
                .is_none_or(|old| old.position < cursor.position)
            {
                *slot = Some(cursor);
            }
        }
    }
}

impl ReadSource for MemberSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        let len = (buf.len().min(CHUNK) as u64).min(self.remaining) as usize;
        if len == 0 {
            return Ok(0);
        }
        let Some(input) = self.input.as_mut() else {
            return Err(tar_headers::invalid(
                &self.path.display(),
                "member stream failed",
            ));
        };
        let check = || {
            if self.cancel.as_ref().is_some_and(|cancel| cancel()) {
                Err(std::io::Error::other(cancelled()))
            } else {
                Ok(())
            }
        };
        let result = (|| {
            check()?;
            match input {
                Input::File(file) => file.read(&mut buf[..len]),
                Input::Decoder(cursor) => {
                    let mut skip = self.offset.saturating_sub(cursor.position);
                    if skip != 0 {
                        let mut discard = vec![0; CHUNK];
                        while skip > 0 {
                            check()?;
                            let step = skip.min(CHUNK as u64);
                            cursor.skip(step, &mut discard)?;
                            skip -= step;
                        }
                    }
                    check()?;
                    cursor.read(&mut buf[..len])
                }
            }
        })();
        match result {
            Ok(0) => {
                self.input = None;
                Err(tar_headers::invalid(
                    &self.path.display(),
                    "truncated member",
                ))
            }
            Ok(read) => {
                self.remaining -= read as u64;
                if self.remaining == 0 {
                    self.park_cursor();
                }
                Ok(read)
            }
            Err(err) => {
                self.input = None;
                Err(map_tar_io(&err, &self.path.display()))
            }
        }
    }

    fn remaining_bytes(&self) -> Option<u64> {
        Some(self.remaining)
    }
}

impl Drop for MemberSource {
    fn drop(&mut self) {
        self.park_cursor();
    }
}

#[cfg(test)]
#[path = "tar_index_tests.rs"]
mod tests;
