//! Shared VFS semantics for passive FTP and WebDAV.
mod ftp;
#[cfg(test)]
mod tests;
mod webdav;

use quickthorn_platform::file_attrs::FileFacts;

use crate::{
    Capabilities, DeleteMode, DirEntry, FileType, ListOptions, ListingStream, Metadata,
    ProviderKind, ReadHandle, ReadSource, RenameOptions, Result, VPath, VfsError, VfsProvider,
    WriteHandle, WriteOptions, WriteSink,
};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    sync::Arc,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(30);
const LIST_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteProtocol {
    Ftp,
    Ftps,
    Implicit,
    WebDav,
    Http,
}

/// Transient credentials. Never serialize or format this structure.
pub struct RemoteOptions {
    pub protocol: RemoteProtocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub root: String,
    pub bearer: bool,
    /// Optional additional trust anchor (DER). Host verification is always required.
    pub trusted_cert: Option<Vec<u8>>,
}
impl Drop for RemoteOptions {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.password);
    }
}
fn invalid(reason: &str) -> VfsError {
    VfsError::InvalidInput {
        message: reason.into(),
    }
}
fn io(_: std::io::Error) -> VfsError {
    VfsError::Io {
        message: "Remote transfer interrupted or staging file unavailable".into(),
    }
}
fn valid_segment(s: &str) -> bool {
    !matches!(s, "" | "." | "..") && !s.contains(['/', '\\', '\0', '\r', '\n'])
}
fn meta(name: &str, dir: bool, size: u64, mtime: Option<i64>) -> Metadata {
    Metadata {
        file_type: if dir { FileType::Dir } else { FileType::File },
        size,
        mtime,
        is_hidden: name.starts_with('.'),
        object_identity: None,
        attributes: Default::default(),
        extras: None,
    }
}
fn bounded(mut source: impl Read) -> Result<String> {
    let mut text = String::new();
    source
        .by_ref()
        .take(LIST_LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(io)?;
    if text.len() as u64 > LIST_LIMIT {
        return Err(invalid("Remote listing exceeds 16 MiB"));
    }
    Ok(text)
}
type Stream = Box<dyn Read + Send>;
trait Transport: Send + Sync {
    fn list(&self, path: &str) -> Result<Vec<DirEntry>>;
    fn stat(&self, path: &str) -> Result<Metadata>;
    fn open(&self, path: &str, offset: u64) -> Result<Stream>;
    fn put(&self, path: &str, file: File) -> Result<()>;
    fn mkdir(&self, path: &str) -> Result<()>;
    fn remove(&self, path: &str, dir: bool) -> Result<()>;
    fn rename(&self, from: &str, to: &str, overwrite: bool) -> Result<()>;
}

#[derive(Clone)]
pub struct RemoteProvider {
    root: String,
    transport: Arc<dyn Transport>,
    protocol: RemoteProtocol,
}
impl RemoteProvider {
    pub fn connect(options: RemoteOptions) -> Result<Self> {
        let protocol = options.protocol;
        let root = options.root.trim_end_matches('/').to_owned();
        if !options.root.starts_with('/')
            || root.split('/').skip(1).any(|s| !valid_segment(s))
            || options.host.is_empty()
            || options.host.contains(['@', '/', '\\', '?', '#'])
            || options.username.contains(['\r', '\n', '\0'])
            || options.password.contains(['\r', '\n', '\0'])
        {
            return Err(invalid("Invalid server, credentials or remote path"));
        }
        let transport: Arc<dyn Transport> = match protocol {
            RemoteProtocol::Http | RemoteProtocol::WebDav => {
                Arc::new(webdav::WebDavProvider::new(options)?)
            }
            _ => Arc::new(ftp::FtpProvider::new(options)?),
        };
        let provider = Self {
            root,
            transport,
            protocol,
        };
        provider.require_dir(&VPath::root())?;
        Ok(provider)
    }
    fn path(&self, path: &VPath) -> Result<String> {
        let mut out = self.root.clone();
        for name in path.segments() {
            let s = name
                .as_os_str()
                .to_str()
                .filter(|s| valid_segment(s))
                .ok_or_else(|| invalid("Invalid remote path component"))?;
            out.push('/');
            out.push_str(s);
        }
        if out.is_empty() {
            out.push('/')
        }
        Ok(out)
    }
    fn require_dir(&self, path: &VPath) -> Result<()> {
        if self.metadata(path)?.is_dir() {
            Ok(())
        } else {
            Err(VfsError::NotADirectory {
                path: path.display(),
            })
        }
    }
    fn destination(&self, path: &VPath) -> Result<Option<Metadata>> {
        let (_, parent) = path
            .segments()
            .split_last()
            .ok_or_else(|| invalid("Cannot replace the remote root"))?;
        self.require_dir(&VPath::from_segments(parent.to_vec()))?;
        match self.metadata(path) {
            Ok(m) => Ok(Some(m)),
            Err(VfsError::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn read_from(&self, path: &VPath, offset: u64) -> Result<ReadHandle> {
        let info = self.metadata(path)?;
        if info.is_dir() {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        let path = self.path(path)?;
        let reader = self.transport.open(&path, offset)?;
        Ok(ReadHandle::new(Box::new(Download {
            transport: self.transport.clone(),
            path,
            reader,
            offset,
            info,
            retried: false,
        })))
    }
}

struct Download {
    transport: Arc<dyn Transport>,
    path: String,
    reader: Stream,
    offset: u64,
    info: Metadata,
    retried: bool,
}
impl ReadSource for Download {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            match self.reader.read(buf) {
                Ok(n) if n != 0 || self.offset >= self.info.size => {
                    self.offset += n as u64;
                    return Ok(n);
                }
                _ if !self.retried && self.offset < self.info.size => {
                    self.retried = true;
                    if self.transport.stat(&self.path)? != self.info {
                        return Err(VfsError::SourceChanged {
                            path: self.path.clone(),
                        });
                    }
                    self.reader = self.transport.open(&self.path, self.offset)?;
                }
                _ => {
                    return Err(VfsError::Io {
                        message: "Incomplete remote download".into(),
                    })
                }
            }
        }
    }

    fn file_facts(&self) -> Option<FileFacts> {
        FileFacts::on_server(self.info.mtime, None)
    }
}

struct Upload {
    provider: RemoteProvider,
    path: VPath,
    file: File,
    overwrite: bool,
}
impl WriteSink for Upload {
    fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
        self.file.write(buf).map_err(io)
    }
    fn abandon(&mut self) {} // The anonymous file is removed by its handle.
    fn finish(&mut self) -> Result<()> {
        let dest = self.provider.path(&self.path)?;
        let parent = dest.rsplit_once('/').map_or("", |p| p.0);
        let temp = format!(
            "{parent}/.quickthorn-upload-{:032x}",
            rand::random::<u128>()
        );
        self.file.rewind().map_err(io)?;
        let transport = &self.provider.transport;
        let uploaded = transport.put(&temp, self.file.try_clone().map_err(io)?);
        if matches!(uploaded, Err(VfsError::AlreadyExists { .. })) {
            return uploaded;
        }
        let result = uploaded.and_then(|_| {
            if let Some(existing) = self.provider.destination(&self.path)? {
                if existing.is_dir() {
                    return Err(VfsError::IsADirectory { path: dest });
                }
                if !self.overwrite {
                    return Err(VfsError::AlreadyExists { path: dest });
                }
            }
            transport.rename(&temp, &dest, self.overwrite)
        });
        if result.is_err() {
            let _ = transport.remove(&temp, false);
        }
        result
    }
}
impl VfsProvider for RemoteProvider {
    fn kind(&self) -> ProviderKind {
        match self.protocol {
            RemoteProtocol::Ftp | RemoteProtocol::Ftps | RemoteProtocol::Implicit => {
                ProviderKind::Ftp
            }
            _ => ProviderKind::WebDav,
        }
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            read: true,
            write: true,
            mkdir: true,
            rename: true,
            delete: true,
            ..Default::default()
        }
    }
    fn list(&self, path: &VPath, _: ListOptions) -> Result<ListingStream> {
        if !matches!(self.protocol, RemoteProtocol::Http | RemoteProtocol::WebDav)
            && !path.segments().is_empty()
        {
            self.require_dir(path)?;
        }
        self.transport
            .list(&self.path(path)?)
            .map(ListingStream::from_entries)
    }
    fn metadata(&self, path: &VPath) -> Result<Metadata> {
        self.transport.stat(&self.path(path)?)
    }
    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        self.read_from(path, 0)
    }
    fn write(&self, path: &VPath, opts: WriteOptions) -> Result<WriteHandle> {
        if self.destination(path)?.is_some_and(|m| m.is_dir()) {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        Ok(WriteHandle::new(Box::new(Upload {
            provider: self.clone(),
            path: path.clone(),
            file: tempfile::tempfile().map_err(io)?,
            overwrite: !opts.no_replace,
        })))
    }
    fn mkdir(&self, path: &VPath) -> Result<()> {
        if path.segments().is_empty() || self.destination(path)?.is_some() {
            return Err(VfsError::AlreadyExists {
                path: path.display(),
            });
        }
        self.transport.mkdir(&self.path(path)?)
    }
    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> Result<()> {
        if from.segments().is_empty() || to.segments().is_empty() {
            return Err(invalid("Cannot rename the remote root"));
        }
        let source = self.metadata(from)?;
        if from == to {
            return Ok(());
        }
        if to.segments().starts_with(from.segments()) {
            return Err(invalid("Cannot move a directory into itself"));
        }
        if let Some(dest) = self.destination(to)? {
            if !opts.overwrite || dest.is_dir() || source.is_dir() {
                return Err(VfsError::AlreadyExists { path: to.display() });
            }
        }
        self.transport
            .rename(&self.path(from)?, &self.path(to)?, opts.overwrite)
    }
    fn delete(&self, path: &VPath, mode: DeleteMode) -> Result<()> {
        if path.segments().is_empty() {
            return Err(invalid("Cannot delete the remote root"));
        }
        let mut stack = vec![(path.clone(), false)];
        while let Some((path, visited)) = stack.pop() {
            let dir = visited || self.metadata(&path)?.is_dir();
            if !dir && mode == DeleteMode::EmptyDirectory {
                return Err(VfsError::NotADirectory {
                    path: path.display(),
                });
            }
            if dir && !visited {
                let mut entries = self.list(&path, Default::default())?.peekable();
                if mode != DeleteMode::Recursive && entries.peek().is_some() {
                    return Err(VfsError::DirectoryNotEmpty {
                        path: path.display(),
                    });
                }
                stack.push((path.clone(), true));
                for row in entries {
                    let mut child = path.clone();
                    child.push(row?.name);
                    stack.push((child, false));
                }
            } else {
                self.transport.remove(&self.path(&path)?, dir)?
            }
        }
        Ok(())
    }
}
