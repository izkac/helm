//! Read-only ISO 9660 and Joliet mounts.

use std::sync::Arc;

use super::byte_source::{self, ArchiveByteSource};
use super::tar_stream::cancelled;
use crate::{
    ArchiveIndexStatus, Capabilities, DirEntry, ListOptions, ListingStream, Metadata, ProviderKind,
    ReadCancellation, ReadHandle, ReadSource, Result, VPath, VfsError, VfsProvider,
};

mod iso_directory;
use iso_directory::{read_volume, Extent, Member, Volume};

pub(super) struct IsoArchiveProvider {
    source: Arc<dyn ArchiveByteSource>,
    volume: Volume,
}

impl IsoArchiveProvider {
    pub(super) fn open(parent: &dyn VfsProvider, path: &VPath) -> Result<Self> {
        Self::from_source(byte_source::open(parent, path)?)
    }

    fn from_source(source: Arc<dyn ArchiveByteSource>) -> Result<Self> {
        let volume = read_volume(source.as_ref())?;
        Ok(Self { source, volume })
    }

    fn locate(&self, path: &VPath, cancel: &dyn Fn() -> bool) -> Result<(Member, Vec<Extent>)> {
        let mut current = self.volume.root.clone();
        let mut ancestors = Vec::new();
        for segment in path.segments() {
            let directory = current.directory(path)?;
            let mut entries =
                self.volume
                    .directory(self.source.as_ref(), directory, &ancestors, cancel)?;
            current = entries.remove(segment).ok_or_else(|| VfsError::NotFound {
                path: path.display(),
            })?;
            ancestors.push(directory);
        }
        Ok((current, ancestors))
    }
}

impl VfsProvider for IsoArchiveProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Archive
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            read: true,
            ..Capabilities::default()
        }
    }

    fn archive_index_status(&self) -> Option<ArchiveIndexStatus> {
        Some(ArchiveIndexStatus {
            archive_size: self.source.len(),
            compressed_bytes: 0,
            members_found: 0,
            building: false,
            udf_present: self.volume.udf_present,
            failure: None,
        })
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> Result<ListingStream> {
        let cancel = || {
            opts.cancel
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
        };
        let (member, ancestors) = self.locate(path, &cancel)?;
        let directory = member.directory(path)?;
        let entries =
            self.volume
                .directory(self.source.as_ref(), directory, &ancestors, &cancel)?;
        Ok(ListingStream::from_iter(entries.into_iter().map(
            |(name, member)| {
                Ok(DirEntry {
                    name,
                    metadata: member.metadata,
                })
            },
        )))
    }

    fn metadata(&self, path: &VPath) -> Result<Metadata> {
        Ok(self.locate(path, &|| false)?.0.metadata)
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        self.read_cancellable(path, Arc::new(|| false))
    }

    fn read_cancellable(&self, path: &VPath, cancel: ReadCancellation) -> Result<ReadHandle> {
        let (member, _) = self.locate(path, cancel.as_ref())?;
        if member.metadata.is_dir() {
            return Err(VfsError::NotRegularFile {
                path: path.display(),
            });
        }
        Ok(ReadHandle::new(Box::new(MemberReader {
            source: self.source.clone(),
            extents: member.extents.into_iter(),
            current: Extent { offset: 0, len: 0 },
            remaining: member.metadata.size,
            cancel,
        })))
    }
}

struct MemberReader {
    source: Arc<dyn ArchiveByteSource>,
    extents: std::vec::IntoIter<Extent>,
    current: Extent,
    remaining: u64,
    cancel: ReadCancellation,
}

impl ReadSource for MemberReader {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        if (self.cancel)() {
            return Err(cancelled());
        }
        while self.current.len == 0 {
            let Some(extent) = self.extents.next() else {
                return Ok(0);
            };
            self.current = extent;
        }
        let count = buf.len().min(self.current.len as usize);
        self.source
            .read_exact_at(self.current.offset, &mut buf[..count])?;
        self.current.offset += count as u64;
        self.current.len -= count as u64;
        self.remaining -= count as u64;
        Ok(count)
    }

    fn remaining_bytes(&self) -> Option<u64> {
        Some(self.remaining)
    }
}

#[cfg(test)]
mod iso_tests;
