//! 7z-backed read-only [`VfsProvider`].

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;

use sevenz_rust::{Archive, BlockDecoder, Error as SevenZError, Password};
use zeroize::Zeroizing;

use super::sevenz_aes::{check_coder, check_header};
use super::{
    ArchiveEncryptionMethod, ArchiveKey, ArchivePassword, ArchivePasswordScope,
    ArchivePasswordSource,
};

use crate::error::{Result, VfsError};
use crate::name::VfsName;
use crate::provider::{
    unsupported, Capabilities, DeleteMode, DirEntry, FileType, ListOptions, ListingStream,
    Metadata, ReadHandle, ReadSource, RenameOptions, VfsProvider, WatchStream, WriteHandle,
    WriteOptions,
};
use crate::vpath::VPath;

/// Shared state for [`SevenZArchiveProvider`].
struct SevenZInner {
    parent: Arc<dyn VfsProvider + Send + Sync>,
    archive_path: VPath,
}

struct SevenZPassword {
    key: ArchiveKey,
    password: ArchivePassword,
    bytes: Zeroizing<Vec<u8>>,
}

/// One indexed member (directory or file) from the 7z central directory.
#[derive(Clone)]
struct SevenZMember {
    /// Archive-relative path without a trailing slash.
    key: String,
    is_dir: bool,
    size: u64,
}

/// Read-only archive provider over a 7z file living on a parent [`VfsProvider`].
///
/// Relative paths are 7z member paths (`/` is the archive root). Mutations
/// always return [`VfsError::Unsupported`]. `watch` is false.
pub struct SevenZArchiveProvider {
    inner: Arc<SevenZInner>,
    passwords: Option<(VPath, Arc<dyn ArchivePasswordSource>)>,
}

impl SevenZArchiveProvider {
    /// Open a 7z file at `archive_path` on `parent`.
    ///
    /// Does not parse the archive eagerly — listing/reading validate contents.
    pub fn new(parent: Arc<dyn VfsProvider + Send + Sync>, archive_path: VPath) -> Self {
        Self {
            inner: Arc::new(SevenZInner {
                parent,
                archive_path,
            }),
            passwords: None,
        }
    }

    /// Attach the mount's password source and the archive's full virtual path.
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

    fn load_bytes(inner: &SevenZInner) -> Result<Vec<u8>> {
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

    fn password(&self, scope: ArchivePasswordScope) -> Result<SevenZPassword> {
        let archive = self
            .passwords
            .as_ref()
            .map_or(&self.inner.archive_path, |(archive, _)| archive);
        let required = || VfsError::ArchivePasswordRequired {
            archive: archive.clone(),
            scope,
            method: ArchiveEncryptionMethod::SevenZAes,
        };
        let (_, source) = self.passwords.as_ref().ok_or_else(required)?;
        let metadata = self.inner.parent.metadata(&self.inner.archive_path)?;
        let key = ArchiveKey {
            path: archive.clone(),
            size: metadata.size,
            mtime: metadata.mtime,
        };
        let password = source.password_for(&key).ok_or_else(required)?;
        let bytes = Zeroizing::new(Password::from(password.expose_secret()).to_vec());
        if bytes.is_empty() {
            return Err(required());
        }
        Ok(SevenZPassword {
            key,
            password,
            bytes,
        })
    }

    fn rejected(&self, password: &SevenZPassword) -> VfsError {
        if let Some((_, source)) = &self.passwords {
            source.reject_if_current(&password.key, &password.password);
        }
        VfsError::ArchivePasswordRejected {
            archive: password.key.path.clone(),
            method: ArchiveEncryptionMethod::SevenZAes,
        }
    }

    fn open_archive(
        &self,
        source: &mut Cursor<Vec<u8>>,
    ) -> Result<(Archive, Option<SevenZPassword>)> {
        let len = source.get_ref().len() as u64;
        match Archive::read(source, len, &[]) {
            Ok(archive) => Ok((archive, None)),
            Err(SevenZError::PasswordRequired) => {
                check_header(source.get_ref())?;
                let password = self.password(ArchivePasswordScope::Headers)?;
                source.set_position(0);
                let archive = Archive::read(source, len, &password.bytes)
                    .map_err(|err| self.map_decode_error(err, Some(&password)))?;
                Ok((archive, Some(password)))
            }
            Err(err) => Err(map_sevenz_error(err)),
        }
    }

    /// Check the headers before publishing a mount. Encrypted members with
    /// clear headers are still verified when read.
    pub fn check_headers(&self) -> Result<()> {
        let mut source = Cursor::new(Self::load_bytes(&self.inner)?);
        self.open_archive(&mut source).map(|_| ())
    }

    fn load_members(&self) -> Result<Vec<SevenZMember>> {
        let mut source = Cursor::new(Self::load_bytes(&self.inner)?);
        let (archive, _) = self.open_archive(&mut source)?;
        Ok(index_members(archive.files.iter()))
    }

    fn map_decode_error(&self, err: SevenZError, password: Option<&SevenZPassword>) -> VfsError {
        if let Some(password) = password {
            if matches!(
                err,
                SevenZError::MaybeBadPassword(_)
                    | SevenZError::Io(..)
                    | SevenZError::ChecksumVerificationFailed
            ) {
                return self.rejected(password);
            }
        }
        map_sevenz_error(err)
    }

    fn member_key(path: &VPath) -> String {
        path.segments()
            .iter()
            .map(VfsName::display)
            .collect::<Vec<_>>()
            .join("/")
    }

    fn read_block_member(
        &self,
        mut archive: Archive,
        source: &mut Cursor<Vec<u8>>,
        index: usize,
        header_password: Option<SevenZPassword>,
    ) -> Result<Vec<u8>> {
        let entry = &archive.files[index];
        if !entry.has_stream {
            return Ok(Vec::new());
        }
        let folder_index = archive.stream_map.file_folder_index[index]
            .ok_or_else(|| invalid_sevenz("missing block for 7z member"))?;
        let folder = &mut archive.folders[folder_index];
        let mut encrypted = false;
        for coder in &folder.coders {
            encrypted |= check_coder(coder.decompression_method_id(), &coder.properties)?;
        }
        let password = if encrypted {
            Some(match header_password {
                Some(password) => password,
                None => self.password(ArchivePasswordScope::Members)?,
            })
        } else {
            None
        };
        let secret = password.as_ref().map_or(&[][..], |p| p.bytes.as_slice());

        let first = archive.stream_map.folder_first_file_index[folder_index];
        // BlockDecoder counts file records, including empty records within a solid block.
        folder.num_unpack_sub_streams = index - first + 1;
        let mut data = Vec::new();
        let mut current = first;
        BlockDecoder::new(folder_index, &archive, secret, source)
            .for_each_entries(&mut |_, reader| {
                if current == index {
                    reader.read_to_end(&mut data).map_err(SevenZError::io)?;
                    return Ok(false);
                }
                std::io::copy(reader, &mut std::io::sink()).map_err(SevenZError::io)?;
                current += 1;
                Ok(true)
            })
            .map_err(|err| self.map_decode_error(err, password.as_ref()))?;
        if data.len() as u64 != entry.size() {
            return Err(match password.as_ref() {
                Some(password) => self.rejected(password),
                None => invalid_sevenz("incomplete 7z member"),
            });
        }
        Ok(data)
    }
}

impl VfsProvider for SevenZArchiveProvider {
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
            write: false,
            mkdir: false,
            delete: false,
            rename: false,
            watch: false,
            atomic_publish: false,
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
        let members = self.load_members()?;
        let entries = list_entries(&members, path)?;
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
        let members = self.load_members()?;
        let key = Self::member_key(path);
        lookup_metadata(&members, path, &key)
    }

    fn archive_member_encrypted(&self, path: &VPath, _: &VPath) -> Result<bool> {
        let mut source = Cursor::new(Self::load_bytes(&self.inner)?);
        let (archive, _) = self.open_archive(&mut source)?;
        let key = Self::member_key(path);
        let Some(index) = archive
            .files
            .iter()
            .position(|entry| !entry.is_directory() && normalize_member_name(entry.name()) == key)
        else {
            return Ok(false);
        };
        let Some(folder) = archive.stream_map.file_folder_index[index] else {
            return Ok(false);
        };
        for coder in &archive.folders[folder].coders {
            if check_coder(coder.decompression_method_id(), &coder.properties)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        if path.segments().is_empty() {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        let mut source = Cursor::new(Self::load_bytes(&self.inner)?);
        let (archive, password) = self.open_archive(&mut source)?;
        let key = Self::member_key(path);
        let index = archive
            .files
            .iter()
            .position(|entry| !entry.is_directory() && normalize_member_name(entry.name()) == key);
        let Some(index) = index else {
            let members = index_members(archive.files.iter());
            return if dir_exists(&members, &key) {
                Err(VfsError::IsADirectory {
                    path: path.display(),
                })
            } else {
                Err(VfsError::NotFound {
                    path: path.display(),
                })
            };
        };
        let data = self.read_block_member(archive, &mut source, index, password)?;
        Ok(ReadHandle::new(Box::new(BytesSource {
            bytes: data,
            pos: 0,
        })))
    }

    fn write(&self, _path: &VPath, _opts: WriteOptions) -> Result<WriteHandle> {
        unsupported("write")
    }

    fn mkdir(&self, _path: &VPath) -> Result<()> {
        unsupported("mkdir")
    }

    fn delete(&self, _path: &VPath, _mode: DeleteMode) -> Result<()> {
        unsupported("delete")
    }

    fn rename(&self, _from: &VPath, _to: &VPath, _opts: RenameOptions) -> Result<()> {
        unsupported("rename")
    }

    fn watch(&self, _path: &VPath) -> Result<WatchStream> {
        unsupported("watch")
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

fn normalize_member_name(name: &str) -> String {
    name.trim_matches('/').replace('\\', "/")
}

fn index_members<'a>(
    files: impl Iterator<Item = &'a sevenz_rust::SevenZArchiveEntry>,
) -> Vec<SevenZMember> {
    let mut members = Vec::new();
    let mut seen_dirs: BTreeMap<String, ()> = BTreeMap::new();
    for entry in files {
        let key = normalize_member_name(entry.name());
        if key.is_empty() {
            continue;
        }
        // Synthesize parent directories so nested members list correctly.
        let mut prefix = String::new();
        let parts: Vec<&str> = key.split('/').collect();
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty() {
                continue;
            }
            if i + 1 < parts.len() {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                seen_dirs.insert(prefix.clone(), ());
            }
        }
        members.push(SevenZMember {
            key,
            is_dir: entry.is_directory(),
            size: entry.size(),
        });
    }
    for dir in seen_dirs.into_keys() {
        if !members.iter().any(|m| m.key == dir) {
            members.push(SevenZMember {
                key: dir,
                is_dir: true,
                size: 0,
            });
        }
    }
    members
}

#[derive(Clone, Copy)]
enum ChildKind {
    Dir,
    File { size: u64 },
}

fn list_entries(members: &[SevenZMember], path: &VPath) -> Result<Vec<DirEntry>> {
    let prefix = SevenZArchiveProvider::member_key(path);
    if !prefix.is_empty() {
        if file_exists(members, &prefix) && !dir_exists(members, &prefix) {
            return Err(VfsError::NotADirectory {
                path: path.display(),
            });
        }
        if !dir_exists(members, &prefix) {
            return Err(VfsError::NotFound {
                path: path.display(),
            });
        }
    }

    let prefix_slash = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };

    let mut children: BTreeMap<String, ChildKind> = BTreeMap::new();
    for member in members {
        let rest = if prefix_slash.is_empty() {
            member.key.as_str()
        } else if let Some(r) = member.key.strip_prefix(&prefix_slash) {
            r
        } else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        let Some((child, kind)) = child_from_rest(rest, member.is_dir, member.size) else {
            continue;
        };
        match children.get(child) {
            Some(ChildKind::Dir) => {}
            Some(ChildKind::File { .. }) if matches!(kind, ChildKind::Dir) => {
                children.insert(child.to_owned(), ChildKind::Dir);
            }
            None => {
                children.insert(child.to_owned(), kind);
            }
            Some(ChildKind::File { .. }) => {}
        }
    }

    Ok(children
        .into_iter()
        .map(|(name, kind)| DirEntry {
            name: VfsName::from(name.as_str()),
            metadata: match kind {
                ChildKind::Dir => Metadata {
                    attributes: Default::default(),
                    object_identity: None,
                    file_type: FileType::Dir,
                    is_hidden: name.starts_with('.'),
                    size: 0,
                    mtime: None,
                    extras: None,
                },
                ChildKind::File { size } => Metadata {
                    attributes: Default::default(),
                    object_identity: None,
                    file_type: FileType::File,
                    is_hidden: name.starts_with('.'),
                    size,
                    mtime: None,
                    extras: None,
                },
            },
        })
        .collect())
}

fn child_from_rest(rest: &str, entry_is_dir: bool, size: u64) -> Option<(&str, ChildKind)> {
    if let Some((first, rem)) = rest.split_once('/') {
        if first.is_empty() {
            return None;
        }
        let _ = rem;
        Some((first, ChildKind::Dir))
    } else if entry_is_dir {
        Some((rest.trim_end_matches('/'), ChildKind::Dir))
    } else {
        Some((rest, ChildKind::File { size }))
    }
}

fn lookup_metadata(members: &[SevenZMember], path: &VPath, key: &str) -> Result<Metadata> {
    if dir_exists(members, key) {
        return Ok(Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type: FileType::Dir,
            is_hidden: path
                .segments()
                .last()
                .is_some_and(|n| n.display().starts_with('.')),
            size: 0,
            mtime: None,
            extras: None,
        });
    }
    if let Some(member) = members.iter().find(|m| m.key == key && !m.is_dir) {
        return Ok(Metadata {
            attributes: Default::default(),
            object_identity: None,
            file_type: FileType::File,
            is_hidden: path
                .segments()
                .last()
                .is_some_and(|n| n.display().starts_with('.')),
            size: member.size,
            mtime: None,
            extras: None,
        });
    }
    Err(VfsError::NotFound {
        path: path.display(),
    })
}

fn file_exists(members: &[SevenZMember], key: &str) -> bool {
    members.iter().any(|m| m.key == key && !m.is_dir)
}

fn dir_exists(members: &[SevenZMember], key: &str) -> bool {
    if members.iter().any(|m| m.key == key && m.is_dir) {
        return true;
    }
    let prefix = format!("{key}/");
    members.iter().any(|m| m.key.starts_with(&prefix))
}

fn invalid_sevenz(message: impl Into<String>) -> VfsError {
    VfsError::InvalidInput {
        message: message.into(),
    }
}

fn map_sevenz_error(err: SevenZError) -> VfsError {
    match err {
        // sevenz-rust formats unrecognized method IDs as a decimal byte array.
        SevenZError::UnsupportedCompressionMethod(ref id) if id.starts_with("[6,") => {
            VfsError::ArchiveEncryptionUnsupported {
                method: "7z cipher",
            }
        }
        SevenZError::UnsupportedCompressionMethod(_)
        | SevenZError::Unsupported(_)
        | SevenZError::ExternalUnsupported => VfsError::Unsupported { op: "sevenz" },
        other => invalid_sevenz(other.to_string()),
    }
}
