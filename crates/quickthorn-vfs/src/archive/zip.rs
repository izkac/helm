//! Zip-backed [`VfsProvider`] with rewrite-on-commit publish.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zip::read::HasZipMetadata;
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::zip_password::EncryptedZipMember;
use crate::error::{Result, VfsError};
use crate::name::VfsName;
use crate::provider::{
    unsupported, Capabilities, DeleteMode, DirEntry, FileType, ListOptions, ListingStream,
    Metadata, ReadHandle, ReadSource, RenameOptions, StagingTag, VfsProvider, WatchStream,
    WriteHandle, WriteOptions, WriteSink,
};
use crate::vpath::VPath;
use crate::{ArchiveKey, ArchivePassword, ArchivePasswordScope, ArchivePasswordSource};

/// ZIP scans visit each local header by absolute offset. BufReader::seek
/// discards the buffer even when that header is already in it. Keep the
/// logical position so seek_relative can reuse those bytes without asking
/// Windows for a position or a new read for every member.
pub(super) struct ZipScan<R> {
    reader: BufReader<R>,
    position: u64,
}

impl<R: Read> ZipScan<R> {
    /// The input is a freshly opened file positioned at byte zero.
    pub(super) fn new(input: R) -> Self {
        Self {
            reader: BufReader::with_capacity(64 * 1024, input),
            position: 0,
        }
    }
}

impl<R: Read> Read for ZipScan<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.reader.read(buf)?;
        self.position = self.position.saturating_add(n as u64);
        Ok(n)
    }
}

impl<R: Read + Seek> Seek for ZipScan<R> {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let delta = match from {
            SeekFrom::Start(offset) => {
                i64::try_from(i128::from(offset) - i128::from(self.position)).ok()
            }
            SeekFrom::Current(delta) => Some(delta),
            SeekFrom::End(_) => None,
        };
        if let Some(delta) = delta {
            if let Some(next) = self.position.checked_add_signed(delta) {
                self.reader.seek_relative(delta)?;
                self.position = next;
                return Ok(next);
            }
        }
        self.position = self.reader.seek(from)?;
        Ok(self.position)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ArchiveStamp {
    size: u64,
    mtime: Option<i64>,
}

struct CachedMember {
    metadata: Metadata,
    zip_index: Option<usize>,
    is_dir: bool,
    is_file: bool,
    encrypted: bool,
}

struct CachedZipIndex {
    stamp: ArchiveStamp,
    dirs: HashMap<String, Vec<DirEntry>>,
    entries: HashMap<String, CachedMember>,
}

/// Shared state for [`ZipArchiveProvider`] and in-flight write sinks.
struct ZipInner {
    parent: Arc<dyn VfsProvider + Send + Sync>,
    archive_path: VPath,
    cache: Mutex<Option<Arc<CachedZipIndex>>>,
}

/// Archive provider over a zip file living on a parent [`VfsProvider`].
///
/// Relative paths are zip member paths (`/` is the archive root). Mutations
/// rebuild the archive and replace the blob on the parent only on success.
pub struct ZipArchiveProvider {
    inner: Arc<ZipInner>,
    passwords: Option<(VPath, Arc<dyn ArchivePasswordSource>)>,
}

impl ZipArchiveProvider {
    /// Open a zip file at `archive_path` on `parent`.
    ///
    /// Does not parse the archive eagerly — listing/reading validate contents.
    pub fn new(parent: Arc<dyn VfsProvider + Send + Sync>, archive_path: VPath) -> Self {
        Self {
            inner: Arc::new(ZipInner {
                parent,
                archive_path,
                cache: Mutex::new(None),
            }),
            passwords: None,
        }
    }

    fn invalidate_cache(inner: &ZipInner) {
        *inner
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn ensure_index(inner: &ZipInner) -> Result<Arc<CachedZipIndex>> {
        let meta = inner.parent.metadata(&inner.archive_path)?;
        let stamp = ArchiveStamp {
            size: meta.size,
            mtime: meta.mtime,
        };
        {
            let guard = inner
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(cached) = guard.as_ref() {
                if cached.stamp == stamp {
                    return Ok(Arc::clone(cached));
                }
            }
        }
        let built = if let Ok(os_path) = inner.parent.to_os_path(&inner.archive_path) {
            let file = std::fs::File::open(&os_path).map_err(|err| VfsError::Io {
                message: format!("{}: {err}", inner.archive_path.display()),
            })?;
            let mut archive =
                ZipArchive::new(BufReader::new(file)).map_err(|err| map_zip_error(&err, "/"))?;
            build_zip_index(&mut archive, stamp)?
        } else {
            let bytes = Self::load_bytes(inner)?;
            let mut archive = Self::open_archive(bytes)?;
            build_zip_index(&mut archive, stamp)?
        };
        let built = Arc::new(built);
        *inner
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&built));
        Ok(built)
    }

    /// Attach the mount's password source. `archive` is the full virtual path,
    /// which can include outer archives or mounts absent from the parent path.
    #[must_use]
    pub fn with_password_source(
        mut self,
        archive: VPath,
        source: Arc<dyn ArchivePasswordSource>,
    ) -> Self {
        self.passwords = Some((archive, source));
        self
    }

    /// Absolute path of the archive file on the parent provider.
    pub fn archive_path(&self) -> &VPath {
        &self.inner.archive_path
    }

    fn load_bytes(inner: &ZipInner) -> Result<Vec<u8>> {
        let mut handle = inner.parent.read(&inner.archive_path)?;
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = handle.read(&mut buf)?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        Ok(bytes)
    }

    fn open_archive(bytes: Vec<u8>) -> Result<ZipArchive<Cursor<Vec<u8>>>> {
        ZipArchive::new(Cursor::new(bytes)).map_err(|err| map_zip_error(&err, "/"))
    }

    fn member_key(path: &VPath) -> String {
        path.segments()
            .iter()
            .map(VfsName::display)
            .collect::<Vec<_>>()
            .join("/")
    }

    fn read_encrypted_member(
        &self,
        archive: ZipArchive<Cursor<&[u8]>>,
        archive_size: u64,
        index: usize,
        member: EncryptedZipMember<'_>,
    ) -> Result<Vec<u8>> {
        let required = |archive: &VPath| VfsError::ArchivePasswordRequired {
            archive: archive.clone(),
            scope: ArchivePasswordScope::Members,
            method: member.method(),
        };
        let (archive_path, source) = self
            .passwords
            .as_ref()
            .ok_or_else(|| required(&self.inner.archive_path))?;
        let metadata = self.inner.parent.metadata(&self.inner.archive_path)?;
        let key = ArchiveKey {
            path: archive_path.clone(),
            size: archive_size,
            mtime: metadata.mtime,
        };
        let password = source
            .password_for(&key)
            .ok_or_else(|| required(archive_path))?;
        let result = member.read(archive, index, &password, archive_path);
        if matches!(result, Err(VfsError::ArchivePasswordRejected { .. })) {
            source.reject_if_current(&key, &password);
        }
        result
    }

    /// Check the first encrypted member's password verifier without decoding
    /// the member. A later read still authenticates the data and checks CRC.
    pub fn verify_password(&self, archive_path: &VPath, password: &ArchivePassword) -> Result<()> {
        let bytes = Self::load_bytes(&self.inner)?;
        let mut archive = ZipArchive::new(Cursor::new(bytes.as_slice()))
            .map_err(|error| map_zip_error(&error, &archive_path.display()))?;
        for index in 0..archive.len() {
            let file = open_entry(&mut archive, index)?;
            let encrypted = EncryptedZipMember::inspect(&file, &bytes, archive_path)?
                .map(|member| member.method());
            drop(file);
            if let Some(method) = encrypted {
                archive
                    .by_index_decrypt(index, password.expose_secret().as_bytes())
                    .map_err(|error| match error {
                        ZipError::InvalidPassword => VfsError::ArchivePasswordRejected {
                            archive: archive_path.clone(),
                            method,
                        },
                        _ => map_zip_error(&error, &archive_path.display()),
                    })?;
                break;
            }
        }
        Ok(())
    }

    fn publish_bytes(inner: &ZipInner, bytes: &[u8]) -> Result<()> {
        let mut handle = inner
            .parent
            .write(&inner.archive_path, WriteOptions::default())?;
        handle.write_all(bytes)?;
        let result = handle.finish();
        Self::invalidate_cache(inner);
        result
    }

    /// Rebuild the archive applying `edit`, then atomically replace the parent blob.
    fn rewrite(inner: &ZipInner, edit: ZipEdit<'_>) -> Result<()> {
        let old = Self::load_bytes(inner)?;
        Self::rewrite_loaded(inner, old, edit)
    }

    fn rewrite_loaded(inner: &ZipInner, old: Vec<u8>, edit: ZipEdit<'_>) -> Result<()> {
        let mut src = Self::open_archive(old)?;
        let mut out = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut out);
            apply_edit(&mut src, &mut writer, edit)?;
            writer
                .finish()
                .map_err(|err| map_zip_error(&err, &inner.archive_path.display()))?;
        }
        Self::publish_bytes(inner, &out.into_inner())
    }
}

/// One archive mutation applied during rewrite-on-commit.
enum ZipEdit<'a> {
    UpsertFile {
        key: &'a str,
        bytes: &'a [u8],
    },
    AddDir {
        key: &'a str,
    },
    Delete {
        key: &'a str,
        recursive: bool,
    },
    Rename {
        from: &'a str,
        to: &'a str,
        overwrite: bool,
    },
}

impl VfsProvider for ZipArchiveProvider {
    fn kind(&self) -> crate::ProviderKind {
        crate::ProviderKind::Archive
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            metadata_no_follow: false,
            read: true,
            read_bounded_no_follow: false,
            write: true,
            mkdir: true,
            delete: true,
            rename: true,
            watch: false,
            atomic_publish: true,
            staged_readback: false,
            fast_copy: false,
            strong_mutation_proof: false,
            undo_backup: false,
            set_mtime: false,
            set_windows_attrs: false,
            create_symlink: false,
            create_hardlink: false,
            create_junction: false,
            set_posix_mode: false,
        }
    }

    fn list(&self, path: &VPath, _opts: ListOptions) -> Result<ListingStream> {
        let index = Self::ensure_index(&self.inner)?;
        let prefix = Self::member_key(path);
        if !prefix.is_empty() {
            match index.entries.get(&prefix) {
                Some(entry) if entry.is_dir => {}
                Some(_) => {
                    return Err(VfsError::NotADirectory {
                        path: path.display(),
                    });
                }
                None => {
                    return Err(VfsError::NotFound {
                        path: path.display(),
                    });
                }
            }
        }
        let entries = index.dirs.get(&prefix).cloned().unwrap_or_default();
        Ok(ListingStream::from_entries(entries))
    }

    fn metadata(&self, path: &VPath) -> Result<Metadata> {
        if path.segments().is_empty() {
            return Ok(Metadata {
                attributes: Default::default(),
                object_identity: None,
                file_type: FileType::Dir,
                is_hidden: false,
                size: 0,
                mtime: None,
                extras: None,
            });
        }
        let index = Self::ensure_index(&self.inner)?;
        let key = Self::member_key(path);
        index
            .entries
            .get(&key)
            .map(|entry| entry.metadata.clone())
            .ok_or_else(|| VfsError::NotFound {
                path: path.display(),
            })
    }

    fn archive_member_encrypted(&self, path: &VPath, _: &VPath) -> Result<bool> {
        let index = Self::ensure_index(&self.inner)?;
        let key = Self::member_key(path);
        Ok(index.entries.get(&key).is_some_and(|entry| entry.encrypted))
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        if path.segments().is_empty() {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        let cached = Self::ensure_index(&self.inner)?;
        let key = Self::member_key(path);
        let member = cached.entries.get(&key).ok_or_else(|| VfsError::NotFound {
            path: path.display(),
        })?;
        if member.is_dir && !member.is_file {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        if !member.encrypted {
            if let (Some(zip_index), Ok(os_path)) = (
                member.zip_index,
                self.inner.parent.to_os_path(&self.inner.archive_path),
            ) {
                let file = std::fs::File::open(&os_path).map_err(|err| VfsError::Io {
                    message: format!("{}: {err}", path.display()),
                })?;
                let mut archive = ZipArchive::new(BufReader::new(file))
                    .map_err(|err| map_zip_error(&err, "/"))?;
                let raw = open_entry(&mut archive, zip_index)?;
                if !raw.encrypted() && !EncryptedZipMember::unsupported_flags(&raw) {
                    if raw.compression() == CompressionMethod::Stored {
                        if let Some(start) = raw.data_start() {
                            let len = raw.size();
                            drop(raw);
                            let mut file =
                                std::fs::File::open(&os_path).map_err(|err| VfsError::Io {
                                    message: format!("{}: {err}", path.display()),
                                })?;
                            file.seek(SeekFrom::Start(start))
                                .map_err(|err| VfsError::Io {
                                    message: format!("{}: {err}", path.display()),
                                })?;
                            return Ok(ReadHandle::new(Box::new(BoundedFileSource {
                                file,
                                remaining: len,
                            })));
                        }
                    }
                    drop(raw);
                    let mut entry = archive
                        .by_index(zip_index)
                        .map_err(|err| map_zip_error(&err, &path.display()))?;
                    let mut content =
                        Vec::with_capacity(usize::try_from(member.metadata.size).unwrap_or(0));
                    entry
                        .read_to_end(&mut content)
                        .map_err(|err| VfsError::Io {
                            message: format!("{}: {err}", path.display()),
                        })?;
                    return Ok(ReadHandle::new(Box::new(BytesSource {
                        bytes: content,
                        pos: 0,
                    })));
                }
            }
        }
        let bytes = Self::load_bytes(&self.inner)?;
        let mut archive = ZipArchive::new(Cursor::new(bytes.as_slice()))
            .map_err(|err| map_zip_error(&err, "/"))?;
        if dir_exists(&mut archive, &key) && !file_exists(&mut archive, &key) {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        let index = entry_index(&mut archive, &key).ok_or_else(|| VfsError::NotFound {
            path: path.display(),
        })?;
        let file = open_entry(&mut archive, index)?;
        if is_dir_name(&member_name(&file)) {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        let encrypted = EncryptedZipMember::inspect(&file, &bytes, path)?;
        drop(file);
        let content = match encrypted {
            Some(member) => {
                self.read_encrypted_member(archive, bytes.len() as u64, index, member)?
            }
            None => {
                let mut file = archive
                    .by_index(index)
                    .map_err(|err| map_zip_error(&err, &path.display()))?;
                let mut content = Vec::new();
                file.read_to_end(&mut content).map_err(|err| VfsError::Io {
                    message: format!("{}: {err}", path.display()),
                })?;
                content
            }
        };
        Ok(ReadHandle::new(Box::new(BytesSource {
            bytes: content,
            pos: 0,
        })))
    }

    fn write(&self, path: &VPath, opts: WriteOptions) -> Result<WriteHandle> {
        if path.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot write over the archive root".to_owned(),
            });
        }
        let bytes = Self::load_bytes(&self.inner)?;
        let mut archive = Self::open_archive(bytes)?;
        let key = Self::member_key(path);

        // Parent directory must already exist (root always does).
        if path.segments().len() > 1 {
            let parent_key = Self::member_key(&VPath::from_segments(
                path.segments()[..path.segments().len() - 1].to_vec(),
            ));
            if !dir_exists(&mut archive, &parent_key) {
                if file_exists(&mut archive, &parent_key) {
                    return Err(VfsError::NotADirectory {
                        path: format!("/{parent_key}"),
                    });
                }
                return Err(VfsError::NotFound {
                    path: format!("/{parent_key}"),
                });
            }
        }

        if dir_exists(&mut archive, &key) && !file_exists(&mut archive, &key) {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }

        Ok(WriteHandle::new(Box::new(ZipWriteSink {
            inner: Arc::clone(&self.inner),
            member_key: key,
            buffer: Vec::new(),
            done: false,
            no_replace: opts.no_replace,
        })))
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<()> {
        // Staging lives in memory until publish; nothing to discard on the parent.
        let _ = (dest, tag);
        Ok(())
    }

    fn mkdir(&self, path: &VPath) -> Result<()> {
        if path.segments().is_empty() {
            return Err(VfsError::AlreadyExists {
                path: path.display(),
            });
        }
        let bytes = Self::load_bytes(&self.inner)?;
        let mut archive = Self::open_archive(bytes)?;
        let key = Self::member_key(path);

        if dir_exists(&mut archive, &key) || file_exists(&mut archive, &key) {
            return Err(VfsError::AlreadyExists {
                path: path.display(),
            });
        }

        if path.segments().len() > 1 {
            let parent_key = Self::member_key(&VPath::from_segments(
                path.segments()[..path.segments().len() - 1].to_vec(),
            ));
            if !dir_exists(&mut archive, &parent_key) {
                if file_exists(&mut archive, &parent_key) {
                    return Err(VfsError::NotADirectory {
                        path: format!("/{parent_key}"),
                    });
                }
                return Err(VfsError::NotFound {
                    path: format!("/{parent_key}"),
                });
            }
        }

        Self::rewrite(&self.inner, ZipEdit::AddDir { key: &key })
    }

    fn delete(&self, path: &VPath, mode: DeleteMode) -> Result<()> {
        if path.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot delete the archive root".to_owned(),
            });
        }
        let bytes = Self::load_bytes(&self.inner)?;
        let mut archive = Self::open_archive(bytes)?;
        let key = Self::member_key(path);
        let is_dir = dir_exists(&mut archive, &key);
        let is_file = file_exists(&mut archive, &key);
        if !is_dir && !is_file {
            return Err(VfsError::NotFound {
                path: path.display(),
            });
        }
        if mode == DeleteMode::EmptyDirectory && (!is_dir || is_file) {
            return Err(VfsError::NotADirectory {
                path: path.display(),
            });
        }
        if is_dir && !is_file {
            if mode != DeleteMode::Recursive && dir_has_children(&mut archive, &key) {
                return Err(VfsError::DirectoryNotEmpty {
                    path: path.display(),
                });
            }
            Self::rewrite(
                &self.inner,
                ZipEdit::Delete {
                    key: &key,
                    recursive: mode == DeleteMode::Recursive,
                },
            )
        } else {
            Self::rewrite(
                &self.inner,
                ZipEdit::Delete {
                    key: &key,
                    recursive: false,
                },
            )
        }
    }

    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> Result<()> {
        if from.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot rename the archive root".to_owned(),
            });
        }
        if from == to {
            return Ok(());
        }
        // Refuse moving a directory into its own descendant.
        if to.segments().len() > from.segments().len()
            && to.segments()[..from.segments().len()] == *from.segments()
        {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "cannot rename {} into its descendant {}",
                    from.display(),
                    to.display()
                ),
            });
        }

        let bytes = Self::load_bytes(&self.inner)?;
        let mut archive = Self::open_archive(bytes)?;
        let from_key = Self::member_key(from);
        let to_key = Self::member_key(to);

        let from_is_dir = dir_exists(&mut archive, &from_key);
        let from_is_file = file_exists(&mut archive, &from_key);
        if !from_is_dir && !from_is_file {
            return Err(VfsError::NotFound {
                path: from.display(),
            });
        }
        if to.segments().len() > 1 {
            let parent_key = Self::member_key(&VPath::from_segments(
                to.segments()[..to.segments().len() - 1].to_vec(),
            ));
            if !dir_exists(&mut archive, &parent_key) {
                return Err(VfsError::NotFound {
                    path: format!("/{parent_key}"),
                });
            }
        }

        let to_is_dir = dir_exists(&mut archive, &to_key);
        let to_is_file = file_exists(&mut archive, &to_key);
        if (to_is_dir || to_is_file) && (to_is_dir || from_is_dir || !opts.overwrite) {
            return Err(VfsError::AlreadyExists { path: to.display() });
        }

        Self::rewrite(
            &self.inner,
            ZipEdit::Rename {
                from: &from_key,
                to: &to_key,
                overwrite: opts.overwrite,
            },
        )
    }

    fn watch(&self, path: &VPath) -> Result<WatchStream> {
        let _ = path;
        unsupported("watch")
    }

    fn to_os_path(&self, path: &VPath) -> Result<PathBuf> {
        let _ = path;
        unsupported("to_os_path")
    }
}

/// In-memory staging sink; publishes by rewriting the parent archive on finish.
struct ZipWriteSink {
    inner: Arc<ZipInner>,
    member_key: String,
    buffer: Vec<u8>,
    done: bool,
    /// [`WriteOptions::no_replace`]: an entry at `member_key` when the
    /// archive is rewritten refuses the publish.
    no_replace: bool,
}

impl ZipWriteSink {
    fn ensure_open(&self) -> Result<()> {
        if self.done {
            Err(VfsError::InvalidInput {
                message: "write handle used after it was completed or abandoned".to_owned(),
            })
        } else {
            Ok(())
        }
    }
}

impl WriteSink for ZipWriteSink {
    fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
        self.ensure_open()?;
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn finish(&mut self) -> Result<()> {
        self.ensure_open()?;
        self.done = true;
        let bytes = std::mem::take(&mut self.buffer);
        // Re-check at publish against the same blob the rewrite starts from,
        // so the check and the publication see one archive state: the name
        // was free when write opened, but a concurrent mkdir or write may have
        // claimed it. Replacing a directory with a file would violate the
        // atomic-publish contract; replacing anything violates no-replace.
        // The buffered bytes are the whole staged artefact, already dropped.
        let blob = ZipArchiveProvider::load_bytes(&self.inner)?;
        let (is_dir, is_file) = {
            let mut archive = ZipArchiveProvider::open_archive(blob.clone())?;
            (
                dir_exists(&mut archive, &self.member_key),
                file_exists(&mut archive, &self.member_key),
            )
        };
        if self.no_replace && (is_dir || is_file) {
            return Err(VfsError::AlreadyExists {
                path: format!("/{}", self.member_key),
            });
        }
        if is_dir && !is_file {
            return Err(VfsError::IsADirectory {
                path: format!("/{}", self.member_key),
            });
        }
        ZipArchiveProvider::rewrite_loaded(
            &self.inner,
            blob,
            ZipEdit::UpsertFile {
                key: &self.member_key,
                bytes: &bytes,
            },
        )
    }

    fn abandon(&mut self) {
        self.done = true;
        self.buffer.clear();
    }
}

struct BytesSource {
    bytes: Vec<u8>,
    pos: usize,
}

impl ReadSource for BytesSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        let remain = self.bytes.len().saturating_sub(self.pos);
        let n = remain.min(buf.len());
        buf[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Zero-copy streaming reader for Stored (uncompressed) local ZIP members.
struct BoundedFileSource {
    file: std::fs::File,
    remaining: u64,
}

impl ReadSource for BoundedFileSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let cap = usize::try_from(self.remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        let n = self
            .file
            .read(&mut buf[..cap])
            .map_err(|err| VfsError::Io {
                message: format!("zip member read: {err}"),
            })?;
        self.remaining = self.remaining.saturating_sub(n as u64);
        Ok(n)
    }
}

/// Build the full directory + member index from the ZIP central directory in
/// one pass so repeated `list()` and `metadata()` calls require zero I/O.
fn build_zip_index<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    stamp: ArchiveStamp,
) -> Result<CachedZipIndex> {
    let mut dir_maps: HashMap<String, BTreeMap<String, ChildKind>> = HashMap::new();
    dir_maps.insert(String::new(), BTreeMap::new());
    let mut entries: HashMap<String, CachedMember> = HashMap::new();

    for i in 0..archive.len() {
        let file = open_entry(archive, i)?;
        let raw_name = member_name(&file);
        let entry_is_dir = is_dir_name(&raw_name);
        let size = file.size();
        let mtime = member_mtime(&file);
        let encrypted = file.encrypted();
        drop(file);

        let trimmed = raw_name.trim_end_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        let segments: Vec<&str> = trimmed.split('/').collect();
        if segments.iter().any(|s| matches!(*s, "" | "." | "..")) {
            continue;
        }

        // Register all implied parent directories along the path.
        let mut parent_key = String::new();
        for &seg in segments.iter().take(segments.len().saturating_sub(1)) {
            let child_key = if parent_key.is_empty() {
                seg.to_owned()
            } else {
                format!("{parent_key}/{seg}")
            };
            insert_child(
                dir_maps.entry(parent_key.clone()).or_default(),
                seg,
                ChildKind::Dir { mtime: None },
            );
            dir_maps.entry(child_key.clone()).or_default();
            entries
                .entry(child_key.clone())
                .and_modify(|e| {
                    e.is_dir = true;
                    e.metadata.file_type = FileType::Dir;
                    e.metadata.size = 0;
                    e.metadata.mtime = None;
                })
                .or_insert_with(|| CachedMember {
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::Dir,
                        is_hidden: seg.starts_with('.'),
                        size: 0,
                        mtime: None,
                        extras: None,
                    },
                    zip_index: None,
                    is_dir: true,
                    is_file: false,
                    encrypted: false,
                });
            parent_key = child_key;
        }

        let Some(&leaf) = segments.last() else {
            continue;
        };
        let full_key = trimmed.to_owned();
        if entry_is_dir {
            insert_child(
                dir_maps.entry(parent_key).or_default(),
                leaf,
                ChildKind::Dir { mtime },
            );
            dir_maps.entry(full_key.clone()).or_default();
            entries
                .entry(full_key)
                .and_modify(|e| {
                    e.is_dir = true;
                    e.metadata.file_type = FileType::Dir;
                    e.metadata.size = 0;
                    e.metadata.mtime = None;
                })
                .or_insert_with(|| CachedMember {
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::Dir,
                        is_hidden: leaf.starts_with('.'),
                        size: 0,
                        mtime: None,
                        extras: None,
                    },
                    zip_index: None,
                    is_dir: true,
                    is_file: false,
                    encrypted: false,
                });
        } else {
            insert_child(
                dir_maps.entry(parent_key).or_default(),
                leaf,
                ChildKind::File { size, mtime },
            );
            entries
                .entry(full_key)
                .and_modify(|e| {
                    e.is_file = true;
                    if e.zip_index.is_none() {
                        e.zip_index = Some(i);
                        e.encrypted = encrypted;
                    }
                    if !e.is_dir {
                        e.metadata.file_type = FileType::File;
                        e.metadata.size = size;
                        e.metadata.mtime = mtime;
                    }
                })
                .or_insert_with(|| CachedMember {
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: leaf.starts_with('.'),
                        size,
                        mtime,
                        extras: None,
                    },
                    zip_index: Some(i),
                    is_dir: false,
                    is_file: true,
                    encrypted,
                });
        }
    }

    let dirs = dir_maps
        .into_iter()
        .map(|(dir_key, children)| {
            let list = children
                .into_iter()
                .map(|(name, kind)| DirEntry {
                    name: VfsName::from(name.as_str()),
                    metadata: match kind {
                        ChildKind::Dir { mtime } => Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::Dir,
                            is_hidden: name.starts_with('.'),
                            size: 0,
                            mtime,
                            extras: None,
                        },
                        ChildKind::File { size, mtime } => Metadata {
                            attributes: Default::default(),
                            object_identity: None,
                            file_type: FileType::File,
                            is_hidden: name.starts_with('.'),
                            size,
                            mtime,
                            extras: None,
                        },
                    },
                })
                .collect();
            (dir_key, list)
        })
        .collect();

    Ok(CachedZipIndex {
        stamp,
        dirs,
        entries,
    })
}

fn insert_child(children: &mut BTreeMap<String, ChildKind>, child: &str, kind: ChildKind) {
    match (children.get(child), kind) {
        (Some(ChildKind::Dir { mtime: None }), ChildKind::Dir { mtime: Some(_) }) => {
            children.insert(child.to_owned(), kind);
        }
        (Some(ChildKind::Dir { .. }), _) => {}
        (Some(ChildKind::File { .. }), ChildKind::Dir { .. }) | (None, _) => {
            children.insert(child.to_owned(), kind);
        }
        (Some(ChildKind::File { .. }), ChildKind::File { .. }) => {}
    }
}

fn apply_edit<R: Read + std::io::Seek, W: Write + std::io::Seek>(
    src: &mut ZipArchive<R>,
    writer: &mut ZipWriter<W>,
    edit: ZipEdit<'_>,
) -> Result<()> {
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    match edit {
        ZipEdit::UpsertFile { key, bytes } => {
            let dir_name = format!("{key}/");
            copy_except(src, writer, |name| name == key || name == dir_name)?;
            writer
                .start_file(key, opts)
                .map_err(|err| map_zip_error(&err, key))?;
            writer.write_all(bytes).map_err(|err| VfsError::Io {
                message: format!("{key}: {err}"),
            })?;
        }
        ZipEdit::AddDir { key } => {
            let dir_name = format!("{key}/");
            copy_except(src, writer, |name| name == dir_name)?;
            writer
                .add_directory(dir_name, opts)
                .map_err(|err| map_zip_error(&err, key))?;
        }
        ZipEdit::Delete { key, recursive } => {
            let dir_prefix = format!("{key}/");
            copy_except(src, writer, |name| {
                if name == key || name == dir_prefix {
                    return true;
                }
                recursive && name.starts_with(&dir_prefix)
            })?;
        }
        ZipEdit::Rename {
            from,
            to,
            overwrite,
        } => {
            let from_dir = format!("{from}/");
            let to_dir = format!("{to}/");
            // Drop destination when overwriting a file.
            copy_except(src, writer, |name| {
                if overwrite && (name == to || name == to_dir) {
                    return true;
                }
                name == from || name == from_dir || name.starts_with(&from_dir)
            })?;
            // Re-add renamed entries from a second pass over a fresh view —
            // we already skipped them; re-open names from the skip set by
            // reading indices we still need. Simpler: gather rename pairs first.
            let mut renames: Vec<(usize, String)> = Vec::new();
            for i in 0..src.len() {
                let file = open_entry(src, i)?;
                let name = member_name(&file);
                if name == from {
                    renames.push((i, to.to_owned()));
                } else if name == from_dir {
                    renames.push((i, to_dir.clone()));
                } else if let Some(rest) = name.strip_prefix(&from_dir) {
                    renames.push((i, format!("{to_dir}{rest}")));
                }
            }
            for (index, new_name) in renames {
                let file = open_entry(src, index)?;
                if file.encrypted() || EncryptedZipMember::unsupported_flags(&file) {
                    return Err(VfsError::Unsupported { op: "rename" });
                }
                writer
                    .raw_copy_file_rename(file, new_name)
                    .map_err(|err| map_zip_error(&err, from))?;
            }
        }
    }
    Ok(())
}

fn copy_except<R, W, F>(src: &mut ZipArchive<R>, writer: &mut ZipWriter<W>, skip: F) -> Result<()>
where
    R: Read + std::io::Seek,
    W: Write + std::io::Seek,
    F: Fn(&str) -> bool,
{
    for index in 0..src.len() {
        let Ok(file) = open_entry(src, index) else {
            continue;
        };
        let name = member_name(&file);
        if skip(&name) {
            continue;
        }
        // The writer can carry WinZip AES metadata through a raw copy. It
        // cannot preserve the encryption flags of ZipCrypto or PKWARE entries.
        if EncryptedZipMember::unsupported_flags(&file)
            || (file.encrypted() && file.get_metadata().aes_mode.is_none())
        {
            return unsupported("rewrite encrypted zip");
        }
        writer
            .raw_copy_file(file)
            .map_err(|err| map_zip_error(&err, &name))?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum ChildKind {
    /// `mtime` is known only when the archive has an explicit entry for the
    /// directory itself; implied parents (`docs/` from `docs/guide.md`) have none.
    Dir {
        mtime: Option<i64>,
    },
    File {
        size: u64,
        mtime: Option<i64>,
    },
}

fn open_entry<'a, R: Read + std::io::Seek>(
    archive: &'a mut ZipArchive<R>,
    index: usize,
) -> Result<zip::read::ZipFile<'a, R>> {
    // A raw entry exposes metadata without constructing a decoder or reading ciphertext.
    archive
        .by_index_raw(index)
        .map_err(|err| map_zip_error(&err, "/"))
}

fn entry_index<R: Read + std::io::Seek>(archive: &mut ZipArchive<R>, name: &str) -> Option<usize> {
    // Members written with `\` separators are matched by normalized name.
    archive.index_for_name(name).or_else(|| {
        (0..archive.len()).find(|&i| open_entry(archive, i).is_ok_and(|f| member_name(&f) == name))
    })
}

fn open_entry_by_name<'a, R: Read + std::io::Seek>(
    archive: &'a mut ZipArchive<R>,
    name: &str,
) -> Result<zip::read::ZipFile<'a, R>> {
    let index = entry_index(archive, name).ok_or_else(|| VfsError::NotFound {
        path: format!("/{name}"),
    })?;
    open_entry(archive, index)
}

/// Member name with `\` separators normalized to `/`.
///
/// Windows tools (PowerShell `Compress-Archive` on Windows PowerShell 5.1,
/// .NET Framework `ZipFile` before 4.6.1) write `docs\guide.md` although the
/// ZIP spec mandates `/`. Normalizing at the one place names enter the
/// provider gives those archives the same hierarchy, lookup and traversal
/// guards as spec-conforming ones. `\` is not a legal name character on
/// Windows, so no real member name is lost.
fn member_name<R: Read>(file: &zip::read::ZipFile<'_, R>) -> String {
    file.name().replace('\\', "/")
}

/// Whether a (normalized) member name denotes a directory entry.
fn is_dir_name(name: &str) -> bool {
    name.ends_with('/')
}

/// Modification time of a member as Unix epoch seconds.
///
/// Prefers the UTC timestamps of the extended-timestamp (`UT`) or NTFS extra
/// fields. Otherwise falls back to the MS-DOS date/time every entry carries.
/// That is a wall-clock time with no zone, so it is read as if it were UTC:
/// the listing shows the stored digits shifted by the viewer's UTC offset
/// rather than guessing the zone of the machine that packed the archive.
pub(crate) fn member_mtime<R: Read>(file: &zip::read::ZipFile<'_, R>) -> Option<i64> {
    for field in file.extra_data_fields() {
        match field {
            zip::extra_fields::ExtraField::ExtendedTimestamp(ts) => {
                if let Some(secs) = ts.mod_time() {
                    return Some(i64::from(secs));
                }
            }
            zip::extra_fields::ExtraField::Ntfs(ntfs) => {
                // FILETIME: 100 ns ticks since 1601-01-01.
                const FILETIME_TO_UNIX_SECS: i64 = 11_644_473_600;
                if let Ok(secs) = i64::try_from(ntfs.mtime() / 10_000_000) {
                    return Some(secs - FILETIME_TO_UNIX_SECS);
                }
            }
        }
    }
    let dt = file.last_modified()?;
    let days = super::days_from_civil(
        i64::from(dt.year()),
        i64::from(dt.month()),
        i64::from(dt.day()),
    );
    Some(
        days * 86_400
            + i64::from(dt.hour()) * 3_600
            + i64::from(dt.minute()) * 60
            + i64::from(dt.second()),
    )
}

fn dir_exists<R: Read + std::io::Seek>(archive: &mut ZipArchive<R>, key: &str) -> bool {
    let dir_name = format!("{key}/");
    for i in 0..archive.len() {
        let Ok(file) = open_entry(archive, i) else {
            continue;
        };
        let name = member_name(&file);
        if name == dir_name || name.starts_with(&dir_name) {
            return true;
        }
    }
    false
}

fn dir_has_children<R: Read + std::io::Seek>(archive: &mut ZipArchive<R>, key: &str) -> bool {
    let dir_name = format!("{key}/");
    for i in 0..archive.len() {
        let Ok(file) = open_entry(archive, i) else {
            continue;
        };
        let name = member_name(&file);
        if name == dir_name {
            continue;
        }
        if name.starts_with(&dir_name) {
            return true;
        }
    }
    false
}

fn file_exists<R: Read + std::io::Seek>(archive: &mut ZipArchive<R>, key: &str) -> bool {
    match open_entry_by_name(archive, key) {
        Ok(file) => !is_dir_name(&member_name(&file)),
        Err(_) => false,
    }
}

pub(super) fn map_zip_error(err: &ZipError, path: &str) -> VfsError {
    match err {
        ZipError::FileNotFound => VfsError::NotFound {
            path: path.to_owned(),
        },
        ZipError::UnsupportedArchive(msg) if *msg == ZipError::PASSWORD_REQUIRED => {
            VfsError::Unsupported { op: "read" }
        }
        ZipError::InvalidPassword => VfsError::Unsupported { op: "read" },
        ZipError::InvalidArchive(msg) => VfsError::InvalidInput {
            message: format!("invalid zip at {path}: {msg}"),
        },
        ZipError::Io(io_err) => VfsError::Io {
            message: format!("{path}: {io_err}"),
        },
        other => VfsError::Other {
            message: format!("{path}: {other}"),
        },
    }
}

/// Largest compressed ZIP member unpacked into an in-memory buffer by the
/// parallel local ZIP unpacker. Larger compressed members fall back to
/// streaming [`crate::ArchiveWalk`] so memory stays bounded.
const PARALLEL_ZIP_COMPRESSED_MAX_BYTES: u64 = 4 * 1024 * 1024;
const PARALLEL_ZIP_STORED_STREAM_THRESHOLD: u64 = 256 * 1024;

/// Shared central-directory index for parallel random-access local ZIP unpack.
///
/// Built once per unpack job when the archive is a local unencrypted `.zip`
/// with unique normalized file member paths (and bounded compressed member
/// sizes). Each worker thread opens one [`LocalZipUnpackWorker`] against this
#[derive(Debug, Clone, Copy)]
struct ZipDirectSpec {
    header_start: u64,
    compressed_size: u64,
    uncompressed_size: u64,
    crc32: u32,
    is_deflate: bool,
    mtime: Option<i64>,
}

/// Shared index for parallel random-access extraction of a local unencrypted
/// `.zip` archive. Built once when an unpack job starts from central-directory
/// metadata alone (zero local-header seeks during indexing), so worker threads
/// open a single raw `std::fs::File` without re-parsing the central directory.
pub struct LocalZipUnpackIndex {
    os_path: PathBuf,
    members: HashMap<Vec<VfsName>, ZipDirectSpec>,
}

impl LocalZipUnpackIndex {
    /// Inspect `archive` on `provider` and return a shared index when it is
    /// eligible for parallel random-access local extraction. Returns `None`
    /// for non-local, non-ZIP, encrypted, duplicate-name, exotic-codec, or
    /// oversized compressed archives so callers fall back transparently to
    /// sequential [`crate::ArchiveWalk`].
    pub fn try_open(provider: &dyn VfsProvider, archive: &VPath) -> Option<Arc<Self>> {
        let os_path = provider.to_os_path(archive).ok()?;
        let file = std::fs::File::open(&os_path).ok()?;
        let mut zip = ZipArchive::new(ZipScan::new(file)).ok()?;
        let mut seen = std::collections::HashSet::with_capacity(zip.len());
        let mut members = HashMap::with_capacity(zip.len());
        for i in 0..zip.len() {
            let raw = zip.by_index_raw(i).ok()?;
            let is_symlink = raw
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000);
            if is_symlink {
                continue;
            }
            let Some((segments, _name, _rel, is_dir_hint)) =
                super::inspect::normalize_member_segments(raw.name())
            else {
                continue;
            };
            if is_dir_hint || raw.is_dir() {
                continue;
            }
            // Duplicate normalized member names require sequential replay order.
            if !seen.insert(segments.clone()) {
                return None;
            }
            // Skip encrypted, exotic-codec, or oversized compressed members so
            // they fall back individually to sequential streaming instead of
            // disabling parallel extraction for every other member in the ZIP.
            if raw.encrypted() {
                continue;
            }
            let is_deflate = match raw.compression() {
                CompressionMethod::Stored => false,
                CompressionMethod::Deflated => true,
                _ => continue,
            };
            let uncompressed_size = raw.size();
            if is_deflate && uncompressed_size > PARALLEL_ZIP_COMPRESSED_MAX_BYTES {
                continue;
            }
            let spec = ZipDirectSpec {
                header_start: raw.header_start(),
                compressed_size: raw.compressed_size(),
                uncompressed_size,
                crc32: raw.crc32(),
                is_deflate,
                mtime: member_mtime(&raw),
            };
            members.insert(segments, spec);
        }
        if members.is_empty() {
            return None;
        }
        Some(Arc::new(Self { os_path, members }))
    }

    /// True when `segments` is directly extractable through this index.
    pub fn contains_member(&self, segments: &[VfsName]) -> bool {
        self.members.contains_key(segments)
    }
}

/// Per-worker seekable ZIP handle reusing a single open file descriptor,
/// reusable read/output buffers, and a reusable raw-Deflate decompressor across
/// all members assigned to that worker thread, with zero central-directory
/// re-parsing.
pub struct LocalZipUnpackWorker {
    index: Arc<LocalZipUnpackIndex>,
    file: std::fs::File,
    comp_buf: Vec<u8>,
    out_buf: Vec<u8>,
    decompress: flate2::Decompress,
}

impl LocalZipUnpackWorker {
    /// Open one raw file handle for a worker thread (no central-directory scan).
    pub fn open(index: Arc<LocalZipUnpackIndex>) -> Result<Self> {
        let file = std::fs::File::open(&index.os_path).map_err(|err| VfsError::Io {
            message: format!("{}: {err}", index.os_path.display()),
        })?;
        Ok(Self {
            index,
            file,
            comp_buf: Vec::new(),
            out_buf: Vec::new(),
            decompress: flate2::Decompress::new(false),
        })
    }

    /// Decode an indexed in-memory member directly into this worker's reusable
    /// buffer (zero per-file heap or inflate-state allocation). Returns
    /// `Ok(None)` when the member is an oversized Stored entry that must stream
    /// from disk via [`Self::read_member`].
    pub fn read_member_into_buf(&mut self, segments: &[VfsName]) -> Result<Option<&[u8]>> {
        const LOCAL_HEADER_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
        const LOCAL_HEADER_LEN: usize = 30;
        // Slack bytes fetched alongside the 30-byte local header in one read so
        // typical filename + extra fields + payload complete in 1 seek + 1 read.
        const HEADER_OVERREAD_SLACK: usize = 256;
        const COALESCED_MAX_PAYLOAD: usize = 256 * 1024;

        let &spec = self
            .index
            .members
            .get(segments)
            .ok_or_else(|| VfsError::NotFound {
                path: VPath::from_segments(segments.to_vec()).display(),
            })?;
        if !spec.is_deflate && spec.uncompressed_size > PARALLEL_ZIP_STORED_STREAM_THRESHOLD {
            return Ok(None);
        }

        let comp_len =
            usize::try_from(spec.compressed_size).map_err(|_| VfsError::InvalidInput {
                message: "zip member compressed size exceeds address space".to_owned(),
            })?;
        let uncomp_len =
            usize::try_from(spec.uncompressed_size).map_err(|_| VfsError::InvalidInput {
                message: "zip member uncompressed size exceeds address space".to_owned(),
            })?;
        let payload_len = if spec.is_deflate {
            comp_len
        } else {
            uncomp_len
        };

        self.file
            .seek(SeekFrom::Start(spec.header_start))
            .map_err(|err| VfsError::Io {
                message: format!("{}: {err}", self.index.os_path.display()),
            })?;

        let payload_range = if payload_len <= COALESCED_MAX_PAYLOAD {
            let want = LOCAL_HEADER_LEN
                .saturating_add(HEADER_OVERREAD_SLACK)
                .saturating_add(payload_len);
            self.comp_buf.resize(want, 0);
            let mut got = 0usize;
            while got < LOCAL_HEADER_LEN {
                let n = self
                    .file
                    .read(&mut self.comp_buf[got..want])
                    .map_err(|err| VfsError::Io {
                        message: format!("{}: {err}", self.index.os_path.display()),
                    })?;
                if n == 0 {
                    return Err(VfsError::Io {
                        message: format!(
                            "{}: unexpected EOF reading zip local header",
                            self.index.os_path.display()
                        ),
                    });
                }
                got += n;
            }
            if self.comp_buf[..4] != LOCAL_HEADER_SIG {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "corrupt zip local header in {}",
                        self.index.os_path.display()
                    ),
                });
            }
            let name_len = usize::from(u16::from_le_bytes([self.comp_buf[26], self.comp_buf[27]]));
            let extra_len = usize::from(u16::from_le_bytes([self.comp_buf[28], self.comp_buf[29]]));
            let payload_off = LOCAL_HEADER_LEN
                .saturating_add(name_len)
                .saturating_add(extra_len);
            let needed = payload_off.saturating_add(payload_len);
            if needed > got {
                if needed > self.comp_buf.len() {
                    self.comp_buf.resize(needed, 0);
                }
                self.file
                    .read_exact(&mut self.comp_buf[got..needed])
                    .map_err(|err| VfsError::Io {
                        message: format!("{}: {err}", self.index.os_path.display()),
                    })?;
            }
            payload_off..needed
        } else {
            let mut hdr = [0u8; LOCAL_HEADER_LEN];
            self.file.read_exact(&mut hdr).map_err(|err| VfsError::Io {
                message: format!("{}: {err}", self.index.os_path.display()),
            })?;
            if hdr[..4] != LOCAL_HEADER_SIG {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "corrupt zip local header in {}",
                        self.index.os_path.display()
                    ),
                });
            }
            let name_len = u64::from(u16::from_le_bytes([hdr[26], hdr[27]]));
            let extra_len = u64::from(u16::from_le_bytes([hdr[28], hdr[29]]));
            let data_start = spec
                .header_start
                .saturating_add(LOCAL_HEADER_LEN as u64)
                .saturating_add(name_len)
                .saturating_add(extra_len);
            self.file
                .seek(SeekFrom::Start(data_start))
                .map_err(|err| VfsError::Io {
                    message: format!("{}: {err}", self.index.os_path.display()),
                })?;
            self.comp_buf.resize(payload_len, 0);
            self.file
                .read_exact(&mut self.comp_buf[..payload_len])
                .map_err(|err| VfsError::Io {
                    message: format!("{}: {err}", self.index.os_path.display()),
                })?;
            0..payload_len
        };

        let result_slice: &[u8] = if !spec.is_deflate {
            &self.comp_buf[payload_range]
        } else {
            self.out_buf.clear();
            let target_cap = uncomp_len.saturating_add(1);
            if self.out_buf.capacity() < target_cap {
                self.out_buf
                    .reserve(target_cap.saturating_sub(self.out_buf.len()));
            }
            self.decompress.reset(false);
            let input = &self.comp_buf[payload_range];
            let mut consumed = 0usize;
            loop {
                let before_in = self.decompress.total_in();
                let before_out = self.decompress.total_out();
                // Ensure spare capacity so `decompress_vec` can write directly
                // into `self.out_buf` without intermediate copies.
                if self.out_buf.len() == self.out_buf.capacity() {
                    if self.out_buf.len() > uncomp_len {
                        break;
                    }
                    self.out_buf.reserve(4096);
                }
                let status = self
                    .decompress
                    .decompress_vec(
                        &input[consumed..],
                        &mut self.out_buf,
                        flate2::FlushDecompress::Finish,
                    )
                    .map_err(|err| VfsError::Io {
                        message: format!("{}: {err}", self.index.os_path.display()),
                    })?;
                consumed += (self.decompress.total_in() - before_in) as usize;
                let produced = self.decompress.total_out() - before_out;
                if (self.out_buf.len() as u64) > spec.uncompressed_size {
                    break;
                }
                match status {
                    flate2::Status::StreamEnd => break,
                    flate2::Status::Ok => {
                        if produced == 0 && consumed == input.len() {
                            return Err(VfsError::InvalidInput {
                                message: format!(
                                    "truncated deflate stream in {}",
                                    self.index.os_path.display()
                                ),
                            });
                        }
                    }
                    flate2::Status::BufError => {
                        if self.out_buf.len() == self.out_buf.capacity() {
                            self.out_buf.reserve(4096);
                        } else if consumed == input.len() {
                            return Err(VfsError::InvalidInput {
                                message: format!(
                                    "truncated deflate stream in {}",
                                    self.index.os_path.display()
                                ),
                            });
                        }
                    }
                }
            }
            if (self.out_buf.len() as u64) != spec.uncompressed_size {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "zip member size mismatch (expected {} bytes, decoded {})",
                        spec.uncompressed_size,
                        self.out_buf.len()
                    ),
                });
            }
            &self.out_buf
        };

        let mut crc = flate2::Crc::new();
        crc.update(result_slice);
        if crc.sum() != spec.crc32 {
            return Err(VfsError::InvalidInput {
                message: format!("zip CRC32 mismatch in {}", self.index.os_path.display()),
            });
        }
        Ok(Some(result_slice))
    }

    /// Read a single indexed member as a lightweight [`DirectZipMember`]
    /// usable as the source provider for normal copy/staging/undo execution.
    pub fn read_member(&mut self, segments: &[VfsName]) -> Result<DirectZipMember> {
        const LOCAL_HEADER_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
        const LOCAL_HEADER_LEN: usize = 30;

        let &spec = self
            .index
            .members
            .get(segments)
            .ok_or_else(|| VfsError::NotFound {
                path: VPath::from_segments(segments.to_vec()).display(),
            })?;
        let is_hidden = segments
            .last()
            .is_some_and(|name| name.as_os_str().as_encoded_bytes().starts_with(b"."));
        let metadata = Metadata {
            object_identity: None,
            file_type: FileType::File,
            is_hidden,
            attributes: Default::default(),
            size: spec.uncompressed_size,
            mtime: spec.mtime,
            extras: None,
        };

        self.file
            .seek(SeekFrom::Start(spec.header_start))
            .map_err(|err| VfsError::Io {
                message: format!("{}: {err}", self.index.os_path.display()),
            })?;
        let mut hdr = [0u8; LOCAL_HEADER_LEN];
        self.file.read_exact(&mut hdr).map_err(|err| VfsError::Io {
            message: format!("{}: {err}", self.index.os_path.display()),
        })?;
        if hdr[..4] != LOCAL_HEADER_SIG {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "corrupt zip local header in {}",
                    self.index.os_path.display()
                ),
            });
        }
        let name_len = u64::from(u16::from_le_bytes([hdr[26], hdr[27]]));
        let extra_len = u64::from(u16::from_le_bytes([hdr[28], hdr[29]]));
        let data_start = spec
            .header_start
            .saturating_add(LOCAL_HEADER_LEN as u64)
            .saturating_add(name_len)
            .saturating_add(extra_len);

        if !spec.is_deflate && spec.uncompressed_size > PARALLEL_ZIP_STORED_STREAM_THRESHOLD {
            return Ok(DirectZipMember {
                metadata,
                content: DirectZipContent::StoredRange {
                    os_path: self.index.os_path.clone(),
                    start: data_start,
                    len: spec.uncompressed_size,
                },
            });
        }

        self.file
            .seek(SeekFrom::Start(data_start))
            .map_err(|err| VfsError::Io {
                message: format!("{}: {err}", self.index.os_path.display()),
            })?;
        let comp_len =
            usize::try_from(spec.compressed_size).map_err(|_| VfsError::InvalidInput {
                message: "zip member compressed size exceeds address space".to_owned(),
            })?;
        let uncomp_len =
            usize::try_from(spec.uncompressed_size).map_err(|_| VfsError::InvalidInput {
                message: "zip member uncompressed size exceeds address space".to_owned(),
            })?;

        let bytes = if !spec.is_deflate {
            let mut out = vec![0u8; uncomp_len];
            self.file.read_exact(&mut out).map_err(|err| VfsError::Io {
                message: format!("{}: {err}", self.index.os_path.display()),
            })?;
            let mut crc = flate2::Crc::new();
            crc.update(&out);
            if crc.sum() != spec.crc32 {
                return Err(VfsError::InvalidInput {
                    message: format!("zip CRC32 mismatch in {}", self.index.os_path.display()),
                });
            }
            out
        } else {
            self.comp_buf.resize(comp_len, 0);
            self.file
                .read_exact(&mut self.comp_buf[..comp_len])
                .map_err(|err| VfsError::Io {
                    message: format!("{}: {err}", self.index.os_path.display()),
                })?;
            let mut out = Vec::with_capacity(uncomp_len);
            let mut decoder = flate2::read::DeflateDecoder::new(&self.comp_buf[..comp_len]);
            let mut bounded = (&mut decoder).take(spec.uncompressed_size.saturating_add(1));
            bounded.read_to_end(&mut out).map_err(|err| VfsError::Io {
                message: format!("{}: {err}", self.index.os_path.display()),
            })?;
            if (out.len() as u64) != spec.uncompressed_size {
                return Err(VfsError::InvalidInput {
                    message: format!(
                        "zip member size mismatch (expected {} bytes, decoded {})",
                        spec.uncompressed_size,
                        out.len()
                    ),
                });
            }
            let mut crc = flate2::Crc::new();
            crc.update(&out);
            if crc.sum() != spec.crc32 {
                return Err(VfsError::InvalidInput {
                    message: format!("zip CRC32 mismatch in {}", self.index.os_path.display()),
                });
            }
            out
        };

        Ok(DirectZipMember {
            metadata,
            content: DirectZipContent::Bytes(Arc::new(bytes)),
        })
    }
}

enum DirectZipContent {
    Bytes(Arc<Vec<u8>>),
    StoredRange {
        os_path: PathBuf,
        start: u64,
        len: u64,
    },
}

struct SharedBytesSource {
    bytes: Arc<Vec<u8>>,
    pos: usize,
}

impl ReadSource for SharedBytesSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        let remaining = &self.bytes[self.pos..];
        let n = remaining.len().min(buf.len());
        buf[..n].copy_from_slice(&remaining[..n]);
        self.pos += n;
        Ok(n)
    }
}

/// Lightweight single-member [`VfsProvider`] produced by [`LocalZipUnpackWorker`].
pub struct DirectZipMember {
    metadata: Metadata,
    content: DirectZipContent,
}

impl VfsProvider for DirectZipMember {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn metadata(&self, _path: &VPath) -> Result<Metadata> {
        Ok(self.metadata.clone())
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        match &self.content {
            DirectZipContent::Bytes(bytes) => Ok(ReadHandle::new(Box::new(SharedBytesSource {
                bytes: Arc::clone(bytes),
                pos: 0,
            }))),
            DirectZipContent::StoredRange {
                os_path,
                start,
                len,
            } => {
                let mut file = std::fs::File::open(os_path).map_err(|err| VfsError::Io {
                    message: format!("{}: {err}", path.display()),
                })?;
                file.seek(SeekFrom::Start(*start))
                    .map_err(|err| VfsError::Io {
                        message: format!("{}: {err}", path.display()),
                    })?;
                Ok(ReadHandle::new(Box::new(BoundedFileSource {
                    file,
                    remaining: *len,
                })))
            }
        }
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn nearby_zip_headers_use_one_underlying_read() -> std::io::Result<()> {
        let mut reader = ZipScan::new(Cursor::new(vec![7; 128 * 1024]));
        let mut header = [0; 30];
        reader.read_exact(&mut header)?;
        let first = reader.reader.get_ref().position();
        for offset in [512, 4096, 32, 8000] {
            reader.seek(SeekFrom::Start(offset))?;
            reader.read_exact(&mut header)?;
            assert_eq!(reader.stream_position()?, offset + 30);
            assert_eq!(reader.reader.get_ref().position(), first);
        }
        assert_eq!(reader.seek(SeekFrom::End(-30))?, 128 * 1024 - 30);
        reader.read_exact(&mut header)?;
        assert_eq!(reader.seek(SeekFrom::Start(0))?, 0);
        assert!(reader.seek(SeekFrom::Current(-1)).is_err());
        Ok(())
    }

    struct CountingReadParent {
        inner: Arc<crate::LocalProvider>,
        reads: AtomicUsize,
    }

    impl VfsProvider for CountingReadParent {
        fn kind(&self) -> crate::ProviderKind {
            self.inner.kind()
        }
        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
        fn list(&self, path: &VPath, opts: ListOptions) -> Result<ListingStream> {
            self.inner.list(path, opts)
        }
        fn metadata(&self, path: &VPath) -> Result<Metadata> {
            self.inner.metadata(path)
        }
        fn read(&self, path: &VPath) -> Result<ReadHandle> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.inner.read(path)
        }
        fn write(&self, path: &VPath, opts: WriteOptions) -> Result<WriteHandle> {
            self.inner.write(path, opts)
        }
        fn mkdir(&self, path: &VPath) -> Result<()> {
            self.inner.mkdir(path)
        }
        fn delete(&self, path: &VPath, mode: DeleteMode) -> Result<()> {
            self.inner.delete(path, mode)
        }
        fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> Result<()> {
            self.inner.rename(from, to, opts)
        }
        fn watch(&self, path: &VPath) -> Result<WatchStream> {
            self.inner.watch(path)
        }
        fn to_os_path(&self, path: &VPath) -> Result<PathBuf> {
            self.inner.to_os_path(path)
        }
    }

    #[test]
    fn zip_index_caches_list_metadata_and_invalidates_on_mutation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zip_file = dir.path().join("sample.zip");
        {
            let f = std::fs::File::create(&zip_file).expect("create");
            let mut writer = ZipWriter::new(f);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            writer.start_file("sub/hello.txt", opts).expect("start");
            writer.write_all(b"cached zip payload").expect("write");
            writer.finish().expect("finish");
        }
        let local = Arc::new(crate::LocalProvider::new(dir.path().to_path_buf()));
        let parent = Arc::new(CountingReadParent {
            inner: local,
            reads: AtomicUsize::new(0),
        });
        let zip = ZipArchiveProvider::new(
            Arc::clone(&parent) as Arc<_>,
            VPath::parse("/sample.zip").expect("vpath"),
        );

        let root_entries: Vec<_> = zip
            .list(&VPath::root(), ListOptions::default())
            .expect("list root")
            .collect::<Result<Vec<_>>>()
            .expect("entries");
        assert_eq!(root_entries.len(), 1);
        let sub_meta = zip
            .metadata(&VPath::parse("/sub/hello.txt").expect("vpath"))
            .expect("meta");
        assert_eq!(sub_meta.size, 18);

        // Local parent fast path reads via direct File (zero parent.read full-blob loads).
        let mut handle = zip
            .read(&VPath::parse("/sub/hello.txt").expect("vpath"))
            .expect("read");
        let mut buf = Vec::new();
        let mut chunk = [0u8; 64];
        loop {
            let n = handle.read(&mut chunk).expect("chunk");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(buf, b"cached zip payload");
        assert_eq!(parent.reads.load(Ordering::Relaxed), 0);

        // Mutation invalidates the cached index so the new entry is immediately visible.
        let mut w = zip
            .write(
                &VPath::parse("/sub/added.txt").expect("vpath"),
                WriteOptions::default(),
            )
            .expect("write");
        w.write_all(b"new").expect("write bytes");
        w.finish().expect("finish");
        let added = zip
            .metadata(&VPath::parse("/sub/added.txt").expect("vpath"))
            .expect("added meta");
        assert_eq!(added.size, 3);
    }
}
