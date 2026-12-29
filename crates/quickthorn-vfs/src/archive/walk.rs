//! A pull interface over the archive decoders' borrowed member streams.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};

use crate::{
    Capabilities, FileType, Metadata, ReadHandle, ReadSource, Result, VPath, VfsError, VfsProvider,
};

use super::{
    inspect_archive_with_access, ArchiveAccess, ArchiveInspectLimits, ArchiveKind,
    ArchiveMemberInfo, ArchiveVisitor, MemberAction,
};

#[cfg(feature = "unrar")]
#[path = "rar_walk.rs"]
mod rar_walk;

type ChunkRequest = (usize, SyncSender<Result<Vec<u8>>>);

enum Event {
    Member(WalkMember),
    Drained(u64),
    End(Result<()>),
}

/// One sequential walk of an archive, driven by requests from the copy worker.
/// The decoder stops at the current member until the caller reads or drops it.
pub struct ArchiveWalk {
    events: Option<Receiver<Event>>,
    worker: Option<JoinHandle<()>>,
    active: Weak<Mutex<Replay>>,
}

impl ArchiveWalk {
    pub fn open(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        kind: ArchiveKind,
        limits: ArchiveInspectLimits,
        stop: impl Fn() -> bool + Send + 'static,
        admit: fn(&str, bool) -> bool,
    ) -> Result<Self> {
        Self::open_with_access(provider, path, kind, limits, stop, admit, None)
    }

    pub fn open_with_access(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        kind: ArchiveKind,
        limits: ArchiveInspectLimits,
        stop: impl Fn() -> bool + Send + 'static,
        admit: fn(&str, bool) -> bool,
        access: Option<ArchiveAccess>,
    ) -> Result<Self> {
        let (output, events) = mpsc::sync_channel(0);
        let worker = thread::Builder::new()
            .name("quickthorn-archive-walk".into())
            .spawn(move || {
                let mut visitor = Walker {
                    output,
                    chunk_size: limits.chunk_size.max(1),
                    stop: &stop,
                    admit,
                };
                let result = visitor.walk(provider.as_ref(), &path, kind, limits, access.as_ref());
                let _ = visitor.output.send(Event::End(result));
            })
            .map_err(io_error)?;
        Ok(Self {
            events: Some(events),
            worker: Some(worker),
            active: Weak::new(),
        })
    }

    pub fn next_member(&mut self, mut drained: impl FnMut(u64)) -> Result<Option<WalkMember>> {
        self.release_member();
        let events = self.events.as_ref().ok_or_else(disconnected)?;
        loop {
            match events.recv().map_err(|_| disconnected())? {
                Event::Member(member) => {
                    self.active = Arc::downgrade(&member.cache);
                    return Ok(Some(member));
                }
                Event::Drained(bytes) => drained(bytes),
                Event::End(result) => return result.map(|()| None),
            }
        }
    }

    fn release_member(&mut self) {
        if let Some(active) = std::mem::take(&mut self.active).upgrade() {
            active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .request
                .take();
        }
    }
}

impl Drop for ArchiveWalk {
    fn drop(&mut self) {
        self.events.take();
        self.release_member();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Walker<'a> {
    output: SyncSender<Event>,
    chunk_size: usize,
    stop: &'a dyn Fn() -> bool,
    admit: fn(&str, bool) -> bool,
}

impl ArchiveVisitor for Walker<'_> {
    fn visit_in_stream_order(&self) -> bool {
        true
    }

    fn stream_all_members(&self) -> bool {
        true
    }

    fn admit_stored_member(&mut self, name: &str, is_link: bool) -> bool {
        (self.admit)(name, is_link)
    }

    fn decide(&mut self, info: &ArchiveMemberInfo) -> MemberAction {
        if info.is_dir {
            MemberAction::Skip
        } else {
            MemberAction::ReadContent
        }
    }

    fn member_error(&mut self, info: &ArchiveMemberInfo, error: VfsError) -> bool {
        self.output
            .send(Event::Member(WalkMember {
                info: info.clone(),
                cache: Arc::new(Mutex::new(Replay {
                    request: None,
                    file: tempfile::spooled_tempfile(self.chunk_size),
                    length: 0,
                    end: Some(Err(error)),
                })),
            }))
            .is_ok()
    }

    fn read_member(&mut self, info: &ArchiveMemberInfo, stream: &mut dyn Read) -> bool {
        let Some(requests) = self.start_member(info.clone()) else {
            return false;
        };
        while let Ok((capacity, reply)) = requests.recv() {
            let mut chunk = vec![0; capacity.min(self.chunk_size)];
            let result = stream
                .read(&mut chunk)
                .map(|len| {
                    chunk.truncate(len);
                    chunk
                })
                .map_err(|error| member_read_error(error, self.stop));
            let eof = result.as_ref().is_ok_and(Vec::is_empty);
            let more = !eof && result.is_ok();
            if reply.send(result).is_err() || !more {
                return eof;
            }
        }
        self.drain(stream)
    }
}

impl Walker<'_> {
    fn walk(
        &mut self,
        provider: &dyn VfsProvider,
        path: &VPath,
        kind: ArchiveKind,
        limits: ArchiveInspectLimits,
        access: Option<&ArchiveAccess>,
    ) -> Result<()> {
        #[cfg(feature = "unrar")]
        if kind == ArchiveKind::Rar {
            return rar_walk::walk(provider, path, limits, self);
        }
        let stop = self.stop;
        let outcome = inspect_archive_with_access(provider, path, kind, limits, stop, self, access);
        if outcome.cancelled || stop() {
            Err(interrupted())
        } else if let Some(error) = outcome.error {
            Err(error)
        } else if outcome.truncated {
            Err(VfsError::InvalidInput {
                message: outcome
                    .message
                    .unwrap_or_else(|| "archive exceeded decompression limits".into()),
            })
        } else {
            outcome
                .message
                .map_or(Ok(()), |message| Err(VfsError::Io { message }))
        }
    }

    fn start_member(&self, info: ArchiveMemberInfo) -> Option<Receiver<ChunkRequest>> {
        let (request, requests) = mpsc::channel();
        let member = WalkMember {
            info,
            cache: Arc::new(Mutex::new(Replay {
                request: Some(request),
                file: tempfile::spooled_tempfile(self.chunk_size),
                length: 0,
                end: None,
            })),
        };
        self.output
            .send(Event::Member(member))
            .ok()
            .map(|()| requests)
    }

    fn drain(&self, stream: &mut dyn Read) -> bool {
        let mut chunk = vec![0; self.chunk_size];
        while !(self.stop)() {
            match stream.read(&mut chunk) {
                Ok(0) => return true,
                Ok(len) if self.output.send(Event::Drained(len as u64)).is_ok() => {}
                _ => return false,
            }
        }
        false
    }
}

/// The current member, usable as a private source mount for normal copies.
/// Drop it and its read handles before advancing or dropping the walk.
pub struct WalkMember {
    pub info: ArchiveMemberInfo,
    cache: Arc<Mutex<Replay>>,
}

impl VfsProvider for WalkMember {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn metadata(&self, _: &VPath) -> Result<Metadata> {
        Ok(Metadata {
            object_identity: None,
            file_type: FileType::File,
            is_hidden: self.info.is_hidden,
            attributes: Default::default(),
            size: self.info.size,
            mtime: self.info.mtime,
            extras: None,
        })
    }

    fn read(&self, _: &VPath) -> Result<ReadHandle> {
        Ok(ReadHandle::new(Box::new(MemberReader {
            cache: Arc::clone(&self.cache),
            position: 0,
        })))
    }
}

// The copy runner can reopen the same source after a late conflict or when
// comparing a recovered publication. Retain only the current member on disk
// so another open doesn't repeat decompression or grow the heap.
struct Replay {
    request: Option<Sender<ChunkRequest>>,
    file: tempfile::SpooledTempFile,
    length: u64,
    end: Option<Result<()>>,
}

impl Replay {
    fn read_at(&mut self, position: u64, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if position < self.length {
            self.file
                .seek(SeekFrom::Start(position))
                .map_err(io_error)?;
            let len = (self.length - position).min(buf.len() as u64) as usize;
            return self.file.read(&mut buf[..len]).map_err(io_error);
        }
        if let Some(end) = &self.end {
            return end.clone().map(|()| 0);
        }
        let chunk = match self.fetch(buf.len()) {
            Ok(chunk) if !chunk.is_empty() => chunk,
            end => {
                let result = end.map(|_| ());
                self.end = Some(result.clone());
                return result.map(|()| 0);
            }
        };
        self.file
            .seek(SeekFrom::Start(self.length))
            .map_err(io_error)?;
        self.file.write_all(&chunk).map_err(io_error)?;
        self.length += chunk.len() as u64;
        buf[..chunk.len()].copy_from_slice(&chunk);
        Ok(chunk.len())
    }

    fn fetch(&self, capacity: usize) -> Result<Vec<u8>> {
        let (reply, result) = mpsc::sync_channel(0);
        self.request
            .as_ref()
            .ok_or_else(disconnected)?
            .send((capacity, reply))
            .map_err(|_| disconnected())?;
        result.recv().map_err(|_| disconnected())?
    }
}

struct MemberReader {
    cache: Arc<Mutex<Replay>>,
    position: u64,
}

impl ReadSource for MemberReader {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = cache.read_at(self.position, buf)?;
        self.position += count as u64;
        Ok(count)
    }
}

fn disconnected() -> VfsError {
    VfsError::Io {
        message: "archive member stream ended unexpectedly".into(),
    }
}

fn member_read_error(error: io::Error, stop: &dyn Fn() -> bool) -> VfsError {
    if stop() {
        interrupted()
    } else if let Some(typed) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<VfsError>())
    {
        typed.clone()
    } else if error.kind() == io::ErrorKind::InvalidData {
        VfsError::InvalidInput {
            message: error.to_string(),
        }
    } else {
        io_error(error)
    }
}

fn interrupted() -> VfsError {
    VfsError::Other {
        message: String::new(),
    }
}

fn io_error(error: io::Error) -> VfsError {
    VfsError::Io {
        message: error.to_string(),
    }
}
