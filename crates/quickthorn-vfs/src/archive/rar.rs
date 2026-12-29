//! RAR-backed read-only [`VfsProvider`] (feature `unrar` only).
//!
//! The `unrar` crate needs a filesystem path, so archive bytes from the parent
//! provider are staged to a tempfile for list/read. Mutations always return
//! [`VfsError::Unsupported`]. `watch` is false.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use unrar::Archive;

use crate::error::{Result, VfsError};
use crate::name::VfsName;
use crate::provider::{
    unsupported, Capabilities, DeleteMode, DirEntry, FileType, ListOptions, ListingStream,
    Metadata, ReadHandle, ReadSource, RenameOptions, VfsProvider, WatchStream, WriteHandle,
    WriteOptions,
};
use crate::vpath::VPath;

/// Shared state for [`RarArchiveProvider`].
struct RarInner {
    parent: Arc<dyn VfsProvider + Send + Sync>,
    archive_path: VPath,
}

/// One indexed member (directory or file) from the rar listing.
#[derive(Clone)]
struct RarMember {
    /// Archive-relative path without a trailing slash.
    key: String,
    is_dir: bool,
    size: u64,
}

/// Read-only archive provider over a rar file living on a parent [`VfsProvider`].
///
/// Relative paths are rar member paths (`/` is the archive root). Mutations
/// always return [`VfsError::Unsupported`]. `watch` is false.
pub struct RarArchiveProvider {
    inner: Arc<RarInner>,
}

impl RarArchiveProvider {
    /// Open a rar file at `archive_path` on `parent`.
    ///
    /// Does not parse the archive eagerly — listing/reading validate contents.
    pub fn new(parent: Arc<dyn VfsProvider + Send + Sync>, archive_path: VPath) -> Self {
        Self {
            inner: Arc::new(RarInner {
                parent,
                archive_path,
            }),
        }
    }

    /// Absolute path of the archive file on the parent provider.
    pub fn archive_path(&self) -> &VPath {
        &self.inner.archive_path
    }

    fn load_bytes(inner: &RarInner) -> Result<Vec<u8>> {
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

    /// Stage archive bytes to a tempfile so `unrar` can open a path.
    fn with_staged_archive<T>(inner: &RarInner, f: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
        let bytes = Self::load_bytes(inner)?;
        let mut tmp = tempfile::Builder::new()
            .prefix("quickthorn-rar-")
            .suffix(".rar")
            .tempfile()
            .map_err(|e| VfsError::Io {
                message: format!("staging rar tempfile: {e}"),
            })?;
        tmp.write_all(&bytes).map_err(|e| VfsError::Io {
            message: format!("writing rar tempfile: {e}"),
        })?;
        tmp.flush().map_err(|e| VfsError::Io {
            message: format!("flushing rar tempfile: {e}"),
        })?;
        let path: PathBuf = tmp.path().to_path_buf();
        f(&path)
    }

    fn load_members(inner: &RarInner) -> Result<Vec<RarMember>> {
        Self::with_staged_archive(inner, |path| {
            let archive = Archive::new(path)
                .open_for_listing()
                .map_err(map_unrar_error)?;
            let mut members = Vec::new();
            let mut seen_dirs: BTreeMap<String, ()> = BTreeMap::new();
            for entry in archive {
                let header = entry.map_err(map_unrar_error)?;
                let key = normalize_member_name(&header.filename.to_string_lossy());
                if key.is_empty() {
                    continue;
                }
                synthesize_parent_dirs(&key, &mut seen_dirs);
                members.push(RarMember {
                    key,
                    is_dir: header.is_directory(),
                    size: header.unpacked_size,
                });
            }
            for dir in seen_dirs.into_keys() {
                if !members.iter().any(|m| m.key == dir) {
                    members.push(RarMember {
                        key: dir,
                        is_dir: true,
                        size: 0,
                    });
                }
            }
            Ok(members)
        })
    }

    fn member_key(path: &VPath) -> String {
        path.segments()
            .iter()
            .map(VfsName::display)
            .collect::<Vec<_>>()
            .join("/")
    }

    fn read_member_bytes(inner: &RarInner, key: &str) -> Result<Vec<u8>> {
        Self::with_staged_archive(inner, |path| {
            let mut archive = Archive::new(path)
                .open_for_processing()
                .map_err(map_unrar_error)?;
            loop {
                let Some(header) = archive.read_header().map_err(map_unrar_error)? else {
                    break;
                };
                let name = normalize_member_name(&header.entry().filename.to_string_lossy());
                if header.entry().is_directory() || name != key {
                    archive = header.skip().map_err(map_unrar_error)?;
                    continue;
                }
                let (data, _rest) = header.read().map_err(map_unrar_error)?;
                return Ok(data);
            }
            Err(VfsError::NotFound {
                path: format!("/{key}"),
            })
        })
    }
}

impl VfsProvider for RarArchiveProvider {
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
        let members = Self::load_members(&self.inner)?;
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
        let members = Self::load_members(&self.inner)?;
        let key = Self::member_key(path);
        lookup_metadata(&members, path, &key)
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        if path.segments().is_empty() {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        let members = Self::load_members(&self.inner)?;
        let key = Self::member_key(path);
        if dir_exists(&members, &key) && !file_exists(&members, &key) {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        if !file_exists(&members, &key) {
            return Err(VfsError::NotFound {
                path: path.display(),
            });
        }
        let data = Self::read_member_bytes(&self.inner, &key)?;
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

fn synthesize_parent_dirs(key: &str, seen_dirs: &mut BTreeMap<String, ()>) {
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
}

#[derive(Clone, Copy)]
enum ChildKind {
    Dir,
    File { size: u64 },
}

fn list_entries(members: &[RarMember], path: &VPath) -> Result<Vec<DirEntry>> {
    let prefix = RarArchiveProvider::member_key(path);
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

fn lookup_metadata(members: &[RarMember], path: &VPath, key: &str) -> Result<Metadata> {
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

fn file_exists(members: &[RarMember], key: &str) -> bool {
    members.iter().any(|m| m.key == key && !m.is_dir)
}

fn dir_exists(members: &[RarMember], key: &str) -> bool {
    if members.iter().any(|m| m.key == key && m.is_dir) {
        return true;
    }
    let prefix = format!("{key}/");
    members.iter().any(|m| m.key.starts_with(&prefix))
}

fn map_unrar_error(err: unrar::error::UnrarError) -> VfsError {
    // Password / unsupported rar features → Unsupported; everything else is
    // corrupt or unreadable input.
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("password") || lower.contains("encrypt") {
        return VfsError::Unsupported { op: "rar" };
    }
    VfsError::InvalidInput { message: msg }
}
